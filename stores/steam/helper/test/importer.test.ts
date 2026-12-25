// SPDX-License-Identifier: MIT
import { afterEach, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import {
  mkdtemp,
  mkdir,
  readFile,
  rm,
  stat,
  symlink,
  writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { Importer, parseImportManifest } from "../src/importer";
import { Installer, type ContentSource } from "../src/installer";
import { steamManifest } from "../src/metadata";
import { exists } from "../src/storage";
import { StateStore } from "./state-fixture";

const roots: string[] = [];
afterEach(async () => {
  await Promise.all(
    roots.splice(0).map((root) => rm(root, { recursive: true, force: true })),
  );
});
const hash = (value: string) => createHash("sha1").update(value).digest("hex");
const file = (path = "bin/game", value = "helloworld", flags = 32) => ({
  filename: path,
  size: value.length,
  flags,
  sha_content: hash(value),
  chunks: [value.slice(0, 5), value.slice(5)]
    .filter(Boolean)
    .map((value, i) => ({
      sha: hash(value),
      offset: i * 5,
      cb_original: value.length,
    })),
});
async function fixture() {
  const root = await mkdtemp(join(tmpdir(), "mygs-import-test-"));
  roots.push(root);
  const store = await StateStore.open(join(root, "private"));
  const sourceDir = join(root, "official/steamapps/common/Fixture"),
    destination = join(root, "managed");
  await mkdir(join(sourceDir, "bin"), { recursive: true });
  await writeFile(join(sourceDir, "bin/game"), "helloworld");
  await writeFile(join(sourceDir, "save.dat"), "newer user progress");
  const acf = join(dirname(dirname(sourceDir)), "appmanifest_1.acf");
  const original = steamManifest(
    "1",
    "Fixture",
    "Fixture",
    "42",
    10,
    "original-owner",
    [{ appId: "1", depotId: "10", manifestId: "100", size: 10 }],
  );
  await writeFile(acf, original);
  const requested: string[] = [];
  const source: ContentSource = {
    owned: async () => ["1"],
    steamId: () => "fixture-owner",
    appInfo: async () => ({
      common: { name: "Fixture", oslist: "linux" },
      config: {
        launch: {
          "0": { executable: "bin/game", config: { oslist: "linux" } },
        },
      },
      depots: {
        "10": {
          config: { oslist: "linux" },
          manifests: { public: { gid: "999", size: 99 } },
        },
        branches: { public: { buildid: "999" } },
      },
    }),
    manifest: async (_app, _depot, manifest) => {
      requested.push(manifest);
      return { files: [file()] };
    },
    chunk: async () => {
      throw Error("Import must never download new game bytes");
    },
  };
  const importer = new Importer(store, source);
  const run = (
    signal = new AbortController().signal,
    progress = (_n: number, _message: string) => {},
  ) => importer.import("1", sourceDir, destination, "linux", signal, progress);
  return {
    root,
    store,
    sourceDir,
    destination,
    acf,
    original,
    requested,
    source,
    importer,
    run,
    installDir: join(destination, "steamapps/common/Fixture"),
  };
}

test("import copies only verified independent content and preserves exact original build", async () => {
  const f = await fixture();
  const result = await f.run();
  expect(result.installed).toBe(true);
  expect(result.managed).toBe(true);
  expect(result.version).toBe("42");
  expect(result.available_version).toBe("999");
  expect(f.requested).toEqual(["100"]);
  expect(result.import_summary).toEqual({
    files: 1,
    bytes: 10,
    original_preserved: true,
    independent_copy: true,
  });
  expect(await readFile(f.acf, "utf8")).toBe(f.original);
  expect(await readFile(join(f.sourceDir, "save.dat"), "utf8")).toBe(
    "newer user progress",
  );
  expect(await exists(join(f.installDir, "save.dat"))).toBe(false);
  const original = await stat(join(f.sourceDir, "bin/game")),
    copy = await stat(join(f.installDir, "bin/game"));
  expect(original.ino).not.toBe(copy.ino);
  expect(copy.nlink).toBe(1);
  const record = (await f.store.installs())["1"];
  expect(record.depots[0].manifestId).toBe("100");
  expect(record.pending).toBe(false);
  expect(await exists(join(f.store.root, "import-1.json"))).toBe(false);
  await new Installer(f.store, f.source, async () => false).uninstall("1");
  expect(await exists(join(f.installDir, "bin/game"))).toBe(false);
  expect(await readFile(join(f.sourceDir, "bin/game"), "utf8")).toBe(
    "helloworld",
  );
  expect(await readFile(f.acf, "utf8")).toBe(f.original);
});

test("cancellation retains verified chunks but publishes no game; resume verifies again", async () => {
  const f = await fixture(),
    controller = new AbortController();
  await expect(
    f.run(controller.signal, () => controller.abort()),
  ).rejects.toThrow("cancelled");
  expect(await exists(f.installDir)).toBe(false);
  expect(await exists(join(f.destination, "steamapps/appmanifest_1.acf"))).toBe(
    false,
  );
  expect(await f.store.installs()).toEqual({});
  const journal = await f.store.read<any>("import-1.json", null);
  expect(journal.phase).toBe("copying");
  expect(await readFile(join(journal.stage, "bin/game"), "utf8")).toBe("hello");
  await writeFile(join(journal.stage, "bin/game"), "wrong");
  expect((await f.run()).installed).toBe(true);
  expect(await readFile(join(f.installDir, "bin/game"), "utf8")).toBe(
    "helloworld",
  );
  expect(await readFile(f.acf, "utf8")).toBe(f.original);
});

test("a cancel during the check of a copied file stops the hash", async () => {
  const f = await fixture(),
    controller = new AbortController();
  // The last chunk is in: only the whole-file hash is left for this file.
  await expect(
    f.run(controller.signal, (n) => n === 1 && controller.abort()),
  ).rejects.toThrow("Operation cancelled");
  const journal = await f.store.read<any>("import-1.json", null);
  expect((await stat(join(journal.stage, "bin/game"))).mode & 0o111).toBe(0);
});

test("failed publication recovers the journal without adopting the source", async () => {
  const f = await fixture();
  let first = true;
  f.source.markPublishing = async () => {
    if (first) {
      first = false;
      throw Error("simulated interruption");
    }
  };
  await expect(f.run()).rejects.toThrow("simulated interruption");
  expect((await f.store.read<any>("import-1.json", null)).phase).toBe(
    "publishing",
  );
  expect((await f.run()).installed).toBe(true);
  expect((await f.store.installs())["1"].installDir).toBe(f.installDir);
});

test("missing or corrupt source bytes produce actionable errors without downloading", async () => {
  const f = await fixture();
  await writeFile(join(f.sourceDir, "bin/game"), "badbytes!!");
  await expect(f.run()).rejects.toThrow(
    "Verify the original installation in Steam",
  );
  expect(await exists(f.installDir)).toBe(false);
  expect(await f.store.installs()).toEqual({});
  expect(await readFile(f.acf, "utf8")).toBe(f.original);
});

test("source build changes prevent publication and resume", async () => {
  const f = await fixture();
  let mutated = false;
  await expect(
    f.run(new AbortController().signal, () => {
      if (!mutated) {
        mutated = true;
        require("node:fs").writeFileSync(
          f.acf,
          f.original.replace('"42"', '"43"'),
        );
      }
    }),
  ).rejects.toThrow("changed the source build");
  await expect(f.run()).rejects.toThrow("source or destination changed");
  expect(await exists(f.installDir)).toBe(false);
});

test("import rejects installed flags combined with an update or other incomplete state", async () => {
  const f = await fixture();
  for (const flags of ["260", "6", "1028", "0"]) {
    const changed = f.original.replace(
      '"StateFlags"\t\t"4"',
      `"StateFlags"\t\t"${flags}"`,
    );
    await writeFile(f.acf, changed);
    await expect(f.run()).rejects.toThrow("installation is incomplete");
    expect(f.requested).toEqual([]);
    expect(await exists(f.installDir)).toBe(false);
    expect(await f.store.installs()).toEqual({});
    expect(await readFile(f.acf, "utf8")).toBe(changed);
  }
  await writeFile(f.acf, f.original);
  expect((await f.run()).installed).toBe(true);
});

test("an update beginning during copying prevents import publication", async () => {
  const f = await fixture();
  let changed = false;
  const updating = f.original.replace(
    '"StateFlags"\t\t"4"',
    '"StateFlags"\t\t"260"',
  );
  await expect(
    f.run(new AbortController().signal, () => {
      if (!changed) {
        changed = true;
        require("node:fs").writeFileSync(f.acf, updating);
      }
    }),
  ).rejects.toThrow("changed the source build");
  expect(await exists(f.installDir)).toBe(false);
  expect(await exists(join(f.destination, "steamapps/appmanifest_1.acf"))).toBe(
    false,
  );
  expect(await f.store.installs()).toEqual({});
  expect(await readFile(f.acf, "utf8")).toBe(updating);
  expect(await readFile(join(f.sourceDir, "save.dat"), "utf8")).toBe(
    "newer user progress",
  );
  await expect(f.run()).rejects.toThrow("installation is incomplete");
});

test("unowned account, unknown depots and unavailable old builds cannot import", async () => {
  const f = await fixture();
  f.source.owned = async () => [];
  await expect(f.run()).rejects.toThrow("does not own");
  expect(f.requested).toEqual([]);
  f.source.owned = async () => ["1"];
  f.source.manifest = async () => {
    throw Error("private credential marker must be redacted");
  };
  await expect(f.run()).rejects.toThrow(
    "Steam could not provide the installed depot version",
  );
  expect(await exists(f.installDir)).toBe(false);
  await writeFile(f.acf, f.original.replace('"10"\n\t\t{', '"11"\n\t\t{'));
  await expect(f.run()).rejects.toThrow("not authorized");
});

test("symlinks, depot traversal and preexisting targets are never adopted", async () => {
  const f = await fixture();
  await rm(join(f.sourceDir, "bin/game"));
  await symlink(join(f.sourceDir, "save.dat"), join(f.sourceDir, "bin/game"));
  await expect(f.run()).rejects.toThrow("Symbolic links");
  await rm(join(f.sourceDir, "bin/game"));
  await writeFile(join(f.sourceDir, "bin/game"), "helloworld");
  f.source.manifest = async () => ({ files: [file("../outside")] });
  await expect(f.run()).rejects.toThrow("Unsafe depot path");
  f.source.manifest = async () => ({ files: [file()] });
  await mkdir(f.installDir, { recursive: true });
  await writeFile(join(f.installDir, "owner-file"), "keep");
  await expect(f.run()).rejects.toThrow("destination changed");
  expect(await readFile(join(f.installDir, "owner-file"), "utf8")).toBe("keep");
});

test("mutable user configuration is preserved only in the original", async () => {
  const f = await fixture();
  f.source.manifest = async () => ({
    files: [file(), file("save.dat", "default config", 1)],
  });
  const result = await f.run();
  expect(result.import_summary.files).toBe(1);
  expect(await exists(join(f.installDir, "save.dat"))).toBe(false);
  expect(await readFile(join(f.sourceDir, "save.dat"), "utf8")).toBe(
    "newer user progress",
  );
});

test("strict original manifest parsing rejects duplicates and malformed nesting", () => {
  for (const content of [
    '"AppState" {"appid" "1" "appid" "2"}',
    '"AppState" {',
    'unquoted "value"',
    '"x" "one" }',
  ])
    expect(() => parseImportManifest(content)).toThrow("manifest is invalid");
});

test("a crash after files and ACF publication recovers without copying or replacing originals", async () => {
  const f = await fixture(),
    saveInstall = f.store.saveInstall.bind(f.store);
  let first = true;
  f.store.saveInstall = async (install) => {
    if (first) {
      first = false;
      throw Error("simulated registry failure");
    }
    return saveInstall(install);
  };
  await expect(f.run()).rejects.toThrow("simulated registry failure");
  expect(await exists(f.installDir)).toBe(true);
  expect(await exists(join(f.destination, "steamapps/appmanifest_1.acf"))).toBe(
    true,
  );
  expect(await f.store.installs()).toEqual({});
  const inode = (await stat(join(f.installDir, "bin/game"))).ino;
  expect((await f.run()).installed).toBe(true);
  expect((await stat(join(f.installDir, "bin/game"))).ino).toBe(inode);
  expect(await readFile(f.acf, "utf8")).toBe(f.original);
});

test("post-copy verification refuses changed stage bytes before ownership publication", async () => {
  const f = await fixture();
  f.source.markPublishing = async () => {
    const journal = await f.store.read<any>("import-1.json", null);
    await writeFile(join(journal.stage, "bin/game"), "tampered!!");
  };
  await expect(f.run()).rejects.toThrow("independent copy changed");
  expect(await exists(f.installDir)).toBe(false);
  expect(await f.store.installs()).toEqual({});
  expect(await readFile(join(f.sourceDir, "bin/game"), "utf8")).toBe(
    "helloworld",
  );
});

test("platform mismatch, unowned DLC and aliases to the original cannot import", async () => {
  const f = await fixture();
  await expect(
    f.importer.import(
      "1",
      f.sourceDir,
      f.destination,
      "windows",
      new AbortController().signal,
      () => {},
    ),
  ).rejects.toThrow("selected platform");
  const originalInfo = await f.source.appInfo("1");
  originalInfo.depots["10"].dlcappid = "2";
  f.source.appInfo = async () => originalInfo;
  await expect(f.run()).rejects.toThrow("not authorized");
  await expect(
    f.importer.import(
      "1",
      f.sourceDir,
      join(f.root, "official"),
      "linux",
      new AbortController().signal,
      () => {},
    ),
  ).rejects.toThrow("separate MyGS library");
  const alias = join(f.root, "alias");
  await symlink(join(f.root, "official"), alias);
  await expect(
    f.importer.import(
      "1",
      f.sourceDir,
      alias,
      "linux",
      new AbortController().signal,
      () => {},
    ),
  ).rejects.toThrow("Symbolic links");
});

test("benign Steam manifest metadata changes do not invalidate the pinned content build", async () => {
  const f = await fixture();
  f.source.markPublishing = async () => {
    await writeFile(
      f.acf,
      f.original.replace('"original-owner"', '"changed-official-owner"'),
    );
  };
  expect((await f.run()).version).toBe("42");
  expect(await readFile(f.acf, "utf8")).toContain("changed-official-owner");
  expect((await f.store.installs())["1"].depots[0].manifestId).toBe("100");
});

test("Windows-on-Linux imports preserve the source platform instead of the host platform", async () => {
  const f = await fixture();
  await writeFile(
    f.acf,
    f.original.replace(
      '"language"\t\t"english"',
      '"language"\t\t"english"\n"platform_override_source" "windows"\n"platform_override_dest" "linux"',
    ),
  );
  const info = await f.source.appInfo("1");
  info.common.oslist = "linux,windows";
  info.depots["10"].config.oslist = "windows";
  info.config.launch["0"].config.oslist = "windows";
  f.source.appInfo = async () => info;
  const result = await f.importer.import(
    "1",
    f.sourceDir,
    f.destination,
    undefined,
    new AbortController().signal,
    () => {},
  );
  expect(result.platform).toBe("windows");
  expect((await f.store.installs())["1"].platform).toBe("windows");
  const copied = parseImportManifest(
    await readFile(join(f.destination, "steamapps/appmanifest_1.acf"), "utf8"),
  );
  expect(copied.AppState.UserConfig.platform_override_source).toBe("windows");
  expect(copied.AppState.UserConfig.platform_override_dest).toBe("linux");
});

test("unrelated stage files are preserved but never published as imported content", async () => {
  const f = await fixture(),
    controller = new AbortController();
  await expect(
    f.run(controller.signal, () => controller.abort()),
  ).rejects.toThrow("cancelled");
  const journal = await f.store.read<any>("import-1.json", null);
  await writeFile(join(journal.stage, "owner-save.dat"), "unrelated progress");
  await expect(f.run()).rejects.toThrow("contains unrelated files");
  expect(await exists(f.installDir)).toBe(false);
  expect(await readFile(join(journal.stage, "owner-save.dat"), "utf8")).toBe(
    "unrelated progress",
  );
  expect(await f.store.installs()).toEqual({});
});

test("manifest-declared empty directories are retained without unrelated source directories", async () => {
  const f = await fixture();
  f.source.manifest = async () => ({
    files: [file(), { filename: "empty/logs", flags: 64 }],
  });
  await mkdir(join(f.sourceDir, "unrelated"));
  const result = await f.run();
  expect((await stat(join(f.installDir, "empty/logs"))).isDirectory()).toBe(
    true,
  );
  expect(await exists(join(f.installDir, "unrelated"))).toBe(false);
  expect(result.import_summary.files).toBe(1);
});

test("a destination symlink introduced during manifest lookup causes no source writes", async () => {
  const f = await fixture();
  f.source.manifest = async () => {
    await symlink(f.sourceDir, f.destination);
    return { files: [file()] };
  };
  await expect(f.run()).rejects.toThrow("Symbolic links");
  expect(await exists(join(f.sourceDir, "steamapps"))).toBe(false);
  expect(await readFile(join(f.sourceDir, "bin/game"), "utf8")).toBe(
    "helloworld",
  );
  expect(await readFile(f.acf, "utf8")).toBe(f.original);
});

test("explicit discard allows a fresh import after a source update and preserves partial user files", async () => {
  const f = await fixture(),
    controller = new AbortController();
  await expect(
    f.run(controller.signal, () => controller.abort()),
  ).rejects.toThrow("cancelled");
  const journal = await f.store.read<any>("import-1.json", null);
  await writeFile(join(journal.stage, "unrelated-save.dat"), "newer progress");
  await writeFile(f.acf, f.original.replace('"42"', '"43"'));
  await expect(f.run()).rejects.toThrow("source or destination changed");
  expect(await f.importer.discard("1")).toEqual({
    discarded: true,
    partial_preserved: true,
  });
  expect(
    await readFile(join(journal.stage, "unrelated-save.dat"), "utf8"),
  ).toBe("newer progress");
  expect((await f.run()).version).toBe("43");
});

test("publication recovery remains pinned to verified content after the original is removed", async () => {
  const f = await fixture();
  let first = true;
  f.source.markPublishing = async () => {
    if (first) {
      first = false;
      throw Error("interrupt before publication");
    }
  };
  await expect(f.run()).rejects.toThrow("interrupt before publication");
  await rm(f.sourceDir, { recursive: true });
  await rm(f.acf);
  f.source.manifest = async () => {
    throw Error("recovery must use its verified saved plan");
  };
  const recovered = await f.run();
  expect(recovered.version).toBe("42");
  expect(await readFile(join(f.installDir, "bin/game"), "utf8")).toBe(
    "helloworld",
  );
  expect(await exists(f.sourceDir)).toBe(false);
});

test("discard never abandons a published target or removes its original", async () => {
  const f = await fixture();
  f.store.saveInstall = async () => {
    throw Error("registry unavailable");
  };
  await expect(f.run()).rejects.toThrow("registry unavailable");
  await expect(f.importer.discard("1")).rejects.toThrow("Resume this import");
  expect(await readFile(join(f.installDir, "bin/game"), "utf8")).toBe(
    "helloworld",
  );
  expect(await readFile(f.acf, "utf8")).toBe(f.original);
});

test("unpublished import discard clears publishing state but published failures retain their fence", async () => {
  const f = await fixture();
  let publishing = false,
    clear = 0;
  f.source.markPublishing = async () => {
    publishing = true;
    await writeFile(join(f.installDir, "..", "unexpected-marker"), "changed");
    throw Error("stop before rename");
  };
  f.source.clearPublishing = async () => {
    publishing = false;
    clear++;
  };
  await expect(f.run()).rejects.toThrow();
  expect(publishing).toBe(true);
  await f.importer.discard("1");
  expect(publishing).toBe(false);
  expect(clear).toBe(1);
});
test("known transient manifest errors preserve their classified retry instead of suggesting an update", async () => {
  const { SafeError } = await import("../src/storage");
  const f = await fixture();
  f.source.manifest = async () => {
    throw new SafeError("Steam is rate limited. Retry later", "rate_limited");
  };
  try {
    await f.run();
    throw Error("must fail");
  } catch (error) {
    expect((error as any).code).toBe("rate_limited");
    expect(String(error)).not.toContain("update");
  }
  expect(await exists(f.installDir)).toBe(false);
});

test("independent import preserves source language in metadata and its launch manifest", async () => {
  const f = await fixture();
  const original = f.original.replace(
    '"language"\t\t"english"',
    '"language"\t\t"french"',
  );
  await writeFile(f.acf, original);
  await f.run();
  expect((await f.store.installs())["1"].language).toBe("french");
  const manifest = parseImportManifest(
    await readFile(join(f.destination, "steamapps/appmanifest_1.acf"), "utf8"),
  );
  expect(manifest.AppState.UserConfig.language).toBe("french");
  expect(await readFile(f.acf, "utf8")).toBe(original);
});
