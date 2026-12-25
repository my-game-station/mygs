import { afterEach, expect, test } from "bun:test";
import {
  lstat,
  mkdir,
  mkdtemp,
  open,
  readFile,
  readlink,
  rm,
  stat,
  symlink,
  writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { execFileSync } from "node:child_process";
import { StateStore } from "./state-fixture";
import { Mover } from "../src/mover";
import { exists } from "../src/storage";
import { existsSync } from "node:fs";

const roots: string[] = [];
afterEach(async () => {
  await Promise.all(
    roots.splice(0).map((root) => rm(root, { recursive: true, force: true })),
  );
});

/** A MyGS install of app 1 at library/steamapps/common/Fixture with its ACF. */
async function installed() {
  const root = await mkdtemp(join(tmpdir(), "mygs-steam-move-"));
  roots.push(root);
  const store = await StateStore.open(join(root, "private"));
  const from = join(root, "library", "steamapps", "common", "Fixture");
  await mkdir(join(from, "bin"), { recursive: true });
  await writeFile(join(from, "bin/game"), "hello", { mode: 0o755 });
  await mkdir(join(from, "saves"));
  await writeFile(join(from, "saves/progress"), "kept");
  await symlink("bin/game", join(from, "run"));
  await writeFile(
    join(root, "library", "steamapps", "appmanifest_1.acf"),
    '"AppState" { "appid" "1" "installdir" "Fixture" }',
  );
  await store.saveInstall({
    appId: "1",
    installDir: from,
    platform: "linux",
    version: "42",
    files: [{ path: "bin/game", sha1: "x" }],
    depots: [],
    manifestHash: "hash",
    pending: false,
  });
  const target = join(root, "other", "steamapps", "common", "Fixture");
  return { root, store, from, target };
}

const crossDevice = async () => {
  throw Object.assign(new Error("cross-device"), { code: "EXDEV" });
};

async function expectMoved(root: string, from: string, target: string) {
  expect(await exists(from)).toBe(false);
  expect(await readFile(join(target, "bin/game"), "utf8")).toBe("hello");
  expect((await stat(join(target, "bin/game"))).mode & 0o111).toBe(0o111);
  expect(await readFile(join(target, "saves/progress"), "utf8")).toBe("kept");
  expect(await readlink(join(target, "run"))).toBe("bin/game");
  expect(
    await exists(join(root, "library", "steamapps", "appmanifest_1.acf")),
  ).toBe(false);
  expect(
    await readFile(
      join(root, "other", "steamapps", "appmanifest_1.acf"),
      "utf8",
    ),
  ).toContain('"installdir" "Fixture"');
}

test("a move on one disk renames the folder, moves the ACF and records the new folder", async () => {
  const { root, store, from, target } = await installed();
  const reports: number[] = [];
  const record = await new Mover(store, async () => false).move(
    "1",
    target,
    new AbortController().signal,
    (fraction) => reports.push(fraction),
  );
  expect(record.installDir).toBe(target);
  expect((await store.installs())["1"].installDir).toBe(target);
  expect((await store.installs())["1"].movingTo).toBeUndefined();
  expect(reports.at(-1)).toBe(1);
  await expectMoved(root, from, target);
  expect(await exists(join(target, ".mygs-moved-from"))).toBe(false);
});

test("a move to another disk copies files, links and modes, then removes the old folder", async () => {
  const { root, store, from, target } = await installed();
  await new Mover(store, async () => false, crossDevice).move(
    "1",
    target,
    new AbortController().signal,
    () => {},
  );
  await expectMoved(root, from, target);
  expect(await exists(join(root, "other/steamapps/common/.mygs-move-1"))).toBe(
    false,
  );
});

test("a stopped copy leaves the old install whole and removes the half copy", async () => {
  const { root, store, from, target } = await installed();
  const controller = new AbortController();
  const mover = new Mover(store, async () => false, crossDevice);
  const moving = mover.move("1", target, controller.signal, (fraction) => {
    if (fraction > 0) controller.abort();
  });
  await expect(moving).rejects.toThrow("cancelled");
  expect(await readFile(join(from, "bin/game"), "utf8")).toBe("hello");
  expect(await exists(target)).toBe(false);
  expect(await exists(join(root, "other/steamapps/common/.mygs-move-1"))).toBe(
    false,
  );
  expect((await store.installs())["1"].installDir).toBe(from);
  expect(
    await exists(join(root, "library", "steamapps", "appmanifest_1.acf")),
  ).toBe(true);
});

test("bad destinations, a running Steam and unmanaged games are refused before anything moves", async () => {
  const { root, store, from, target } = await installed();
  const mover = new Mover(store, async () => false);
  const signal = new AbortController().signal;
  for (const bad of [
    join(from, "steamapps", "common", "Fixture"),
    join(root, "other", "Fixture"),
    "relative/steamapps/common/Fixture",
  ])
    await expect(mover.move("1", bad, signal, () => {})).rejects.toThrow();
  await mkdir(target, { recursive: true });
  await expect(mover.move("1", target, signal, () => {})).rejects.toThrow(
    "already",
  );
  await rm(target, { recursive: true });
  await expect(
    new Mover(store, async () => true).move("1", target, signal, () => {}),
  ).rejects.toThrow("Close Steam");
  await expect(mover.move("2", target, signal, () => {})).rejects.toThrow();
  expect(await readFile(join(from, "bin/game"), "utf8")).toBe("hello");
  expect((await store.installs())["1"].installDir).toBe(from);
});

test("a move interrupted after the rename finishes on the next request", async () => {
  const { root, store, from, target } = await installed();
  await mkdir(join(root, "other", "steamapps", "common"), { recursive: true });
  const { rename } = await import("node:fs/promises");
  await rename(from, target);
  await rename(
    join(root, "library", "steamapps", "appmanifest_1.acf"),
    join(root, "other", "steamapps", "appmanifest_1.acf"),
  );
  const record = (await store.installs())["1"];
  await store.saveInstall({ ...record, movingTo: target });
  const moved = await new Mover(store, async () => false).move(
    "1",
    target,
    new AbortController().signal,
    () => {},
  );
  expect(moved.installDir).toBe(target);
  expect((await store.installs())["1"].movingTo).toBeUndefined();
  expect((await lstat(join(target, "bin/game"))).isFile()).toBe(true);
});

/** Wraps one FileHandle method for the duration of `run`. */
async function spyHandle(
  method: "datasync" | "read",
  spy: () => void,
  run: () => Promise<unknown>,
) {
  const probePath = join(tmpdir(), `mygs-move-probe-${process.pid}`);
  const probe = await open(probePath, "w");
  const proto = Object.getPrototypeOf(probe);
  await probe.close();
  await rm(probePath, { force: true });
  const original = proto[method];
  proto[method] = function (this: unknown, ...args: unknown[]) {
    spy();
    return original.apply(this, args);
  };
  try {
    await run();
  } finally {
    proto[method] = original;
  }
}

test("a move to another disk flushes every copied file before the old folder goes", async () => {
  const { root, store, from, target } = await installed();
  let synced = 0;
  await spyHandle(
    "datasync",
    () => {
      synced++;
      expect(existsSync(from)).toBe(true);
    },
    () =>
      new Mover(store, async () => false, crossDevice).move(
        "1",
        target,
        new AbortController().signal,
        () => {},
      ),
  );
  expect(synced).toBe(2);
  await expectMoved(root, from, target);
  expect(await exists(join(target, ".mygs-moved-from"))).toBe(false);
});

test("a cancel stops a cross-disk copy in the middle of a large file", async () => {
  const { root, store, from, target } = await installed();
  await writeFile(join(from, "bin/big"), Buffer.alloc(4 << 20, 1));
  const controller = new AbortController();
  let reads = 0;
  const moving = spyHandle(
    "read",
    () => {
      if (++reads === 2) controller.abort();
    },
    () =>
      new Mover(store, async () => false, crossDevice).move(
        "1",
        target,
        controller.signal,
        () => {},
      ),
  );
  await expect(moving).rejects.toThrow("cancelled");
  expect(reads).toBeLessThan(4);
  expect(await exists(join(root, "other/steamapps/common/.mygs-move-1"))).toBe(
    false,
  );
  expect((await store.installs())["1"].installDir).toBe(from);
});

test("a cross-disk move stopped after its copy was complete copies again and keeps what the old folder gained since", async () => {
  const { root, store, from, target } = await installed();
  await mkdir(join(root, "other", "steamapps", "common"), { recursive: true });
  execFileSync("cp", ["-a", from, target]);
  await writeFile(join(target, ".mygs-moved-from"), from);
  const record = (await store.installs())["1"];
  await store.saveInstall({ ...record, movingTo: target });
  // The game kept running from the old folder after the failed move.
  await writeFile(join(from, "saves/progress"), "newer");
  const moved = await new Mover(store, async () => false).move(
    "1",
    target,
    new AbortController().signal,
    () => {},
  );
  expect(moved.installDir).toBe(target);
  expect((await store.installs())["1"].movingTo).toBeUndefined();
  expect(await readFile(join(target, "saves/progress"), "utf8")).toBe("newer");
  expect(await exists(from)).toBe(false);
  expect(await exists(join(target, ".mygs-moved-from"))).toBe(false);
});

test("a cross-disk copy that fails after its rename keeps the old folder and drops the copy", async () => {
  const { root, store, from, target } = await installed();
  const mover = new Mover(store, async () => false, crossDevice);
  // The record save that follows the finished copy fails (for example a full disk).
  const save = store.saveInstall.bind(store);
  store.saveInstall = async (record) => {
    if (record.installDir === target) throw new Error("disk full");
    return save(record);
  };
  await expect(
    mover.move("1", target, new AbortController().signal, () => {}),
  ).rejects.toThrow();
  const record = (await store.installs())["1"];
  expect(record.installDir).toBe(from);
  expect(record.movingTo).toBeUndefined();
  expect(await exists(target)).toBe(false);
  expect(await readFile(join(from, "saves/progress"), "utf8")).toBe("kept");
  expect(
    await exists(join(root, "other", "steamapps", "appmanifest_1.acf")),
  ).toBe(false);
});

test("retry cleans up a cross-disk move interrupted after publishing the install", async () => {
  const { root, store, from, target } = await installed();
  const mover = new Mover(store, async () => false, crossDevice);
  const save = store.saveInstall.bind(store);
  store.saveInstall = async (record) => {
    await save(record);
    if (record.installDir === target) throw new Error("interrupted after publishing");
  };
  const signal = new AbortController().signal;
  await expect(mover.move("1", target, signal, () => {})).rejects.toThrow(
    "interrupted after publishing",
  );
  expect((await store.installs())["1"].installDir).toBe(target);
  expect(await exists(from)).toBe(true);

  store.saveInstall = save;
  await new Mover(store, async () => false).move("1", target, signal, () => {});
  await expectMoved(root, from, target);
});

test("recovering a published move preserves later writes in the old library", async () => {
  const { store, from, target } = await installed();
  const save = store.saveInstall.bind(store);
  store.saveInstall = async (record) => {
    await save(record);
    if (record.installDir === target) throw new Error("interrupted");
  };
  const signal = new AbortController().signal;
  const mover = new Mover(store, async () => false, crossDevice);
  await expect(mover.move("1", target, signal, () => {})).rejects.toThrow(
    "interrupted",
  );

  store.saveInstall = save;
  const added = join(from, "saves/updated");
  await writeFile(added, "new progress");
  await expect(mover.move("1", target, signal, () => {})).rejects.toThrow(
    "the old files were kept",
  );
  expect(await readFile(added, "utf8")).toBe("new progress");
  expect(await readFile(join(target, "saves/progress"), "utf8")).toBe("kept");
});

test("a stale move never adopts a folder someone else made at its target", async () => {
  const { root, store, from, target } = await installed();
  // The helper died during a cross-disk copy; Steam later installed the game there.
  await mkdir(join(target, "bin"), { recursive: true });
  await writeFile(join(target, "bin/game"), "steam's copy");
  await writeFile(
    join(root, "other", "steamapps", "appmanifest_1.acf"),
    '"AppState" { "appid" "1" "installdir" "Fixture" "steam" "1" }',
  );
  const record = (await store.installs())["1"];
  await store.saveInstall({ ...record, movingTo: target });
  const elsewhere = join(root, "third", "steamapps", "common", "Fixture");
  const moved = await new Mover(store, async () => false).move(
    "1",
    elsewhere,
    new AbortController().signal,
    () => {},
  );
  expect(moved.installDir).toBe(elsewhere);
  expect(await readFile(join(elsewhere, "saves/progress"), "utf8")).toBe(
    "kept",
  );
  expect(await readFile(join(target, "bin/game"), "utf8")).toBe("steam's copy");
  expect(
    await readFile(
      join(root, "other", "steamapps", "appmanifest_1.acf"),
      "utf8",
    ),
  ).toContain('"steam" "1"');
});

test("retrying a move elsewhere removes the interrupted partial copy", async () => {
  const { root, store, from, target } = await installed();
  const partial = join(root, "other/steamapps/common/.mygs-move-1");
  await mkdir(partial, { recursive: true });
  await writeFile(join(partial, "partial-game"), "unfinished");
  const record = (await store.installs())["1"];
  await store.saveInstall({ ...record, movingTo: target });
  const elsewhere = join(root, "third", "steamapps", "common", "Fixture");

  const moved = await new Mover(store, async () => false).move(
    "1",
    elsewhere,
    new AbortController().signal,
    () => {},
  );

  expect(moved.installDir).toBe(elsewhere);
  expect(await exists(partial)).toBe(false);
  expect(await readFile(join(elsewhere, "saves/progress"), "utf8")).toBe("kept");
  expect(await exists(from)).toBe(false);
});
