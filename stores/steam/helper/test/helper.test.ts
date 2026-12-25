import { afterEach, expect, test } from "bun:test";
import {
  mkdtemp,
  mkdir,
  readFile,
  writeFile,
  symlink,
  rm,
  stat,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createHash } from "node:crypto";
import { exists, safePath } from "../src/storage";
import { StateStore } from "./state-fixture";
import {
  resolveDepots,
  toGame,
  steamManifest,
  chooseDepotLanguage,
} from "../src/metadata";
import { Installer } from "../src/installer";
import { parseAcf } from "../src/registration";
import { Protocol } from "../src/protocol";

const roots: string[] = [];
async function fixture() {
  const root = await mkdtemp(join(tmpdir(), "mygs-steam-test-"));
  roots.push(root);
  return root;
}
afterEach(async () => {
  await Promise.all(
    roots.splice(0).map((root) => rm(root, { recursive: true, force: true })),
  );
});
const hash = (data: string) => createHash("sha1").update(data).digest("hex");
const info = {
  common: { name: "Fixture", type: "Game", oslist: "linux,windows" },
  config: {
    installdir: "Fixture",
    launch: {
      "0": {
        executable: "bin/game",
        arguments: '--fullscreen "two words"',
        config: { oslist: "linux", osarch: "64" },
      },
    },
  },
  depots: {
    "10": {
      config: { oslist: "linux", osarch: "64" },
      manifests: { public: { gid: "100", size: "5" } },
    },
    "11": {
      config: { oslist: "windows" },
      manifests: { public: { gid: "101", size: "7" } },
    },
    branches: { public: { buildid: "42" } },
  },
};

test("private state is owner-only and token is never returned by status data", async () => {
  const root = await fixture();
  const store = await StateStore.open(join(root, "private"));
  await store.saveSession({
    refreshToken: "secret",
    steamId: "76561197960265729",
    accountName: "owner",
  });
  expect((await stat(join(root, "private", "session.json"))).mode & 0o777).toBe(
    0o600,
  );
  expect((await stat(join(root, "private"))).mode & 0o777).toBe(0o700);
  expect(await store.loadSession()).toEqual({
    refreshToken: "secret",
    steamId: "76561197960265729",
    accountName: "owner",
  });
});
test("safe paths reject traversal, absolute paths and symlink parent escapes", async () => {
  const root = await fixture();
  await mkdir(join(root, "game"));
  await mkdir(join(root, "outside"));
  await symlink(join(root, "outside"), join(root, "game", "link"));
  for (const file of [
    "../outside/save",
    "/etc/passwd",
    "link/save",
    "dir/../../escape",
    "C:\\escape",
    "dir\\..\\escape",
  ])
    await expect(safePath(join(root, "game"), file)).rejects.toThrow();
  expect(await safePath(join(root, "game"), "bin/game")).toBe(
    join(root, "game", "bin/game"),
  );
});
test("depot selection respects platform/arch/language and resolves shared depots", async () => {
  const depots = await resolveDepots(
    "1",
    info as any,
    "linux",
    "64",
    "english",
    async () => {
      throw Error("unexpected");
    },
  );
  expect(depots.map((d) => d.depotId)).toEqual(["10"]);
  const shared = {
    ...info,
    depots: {
      "12": { depotfromapp: "2", config: { oslist: "linux" } },
      branches: { public: { buildid: "1" } },
    },
  };
  expect(
    await resolveDepots(
      "1",
      shared as any,
      "linux",
      "64",
      "english",
      async () => ({
        depots: { "12": { manifests: { public: { gid: "111", size: "3" } } } },
      }),
    ),
  ).toEqual([{ appId: "2", depotId: "12", manifestId: "111", size: 3 }]);
});
const licenseInfo = {
  ...info,
  depots: {
    ...info.depots,
    "12": { manifests: { public: "102" } },
    "13": { dlcappid: "2", manifests: { public: "103" } },
  },
};
async function licensedDepotIds(depots?: string[], apps = ["1"]) {
  const selected = await resolveDepots(
    "1",
    licenseInfo,
    "linux",
    "64",
    "english",
    async () => {
      throw Error("unexpected");
    },
    new Set(),
    new Set(apps),
    false,
    depots && new Set(depots),
  );
  return selected.map((d) => d.depotId);
}
test("depot selection skips matching depots outside the account licenses", async () => {
  expect(await licensedDepotIds(["10"])).toEqual(["10"]);
  await expect(licensedDepotIds(["11"])).rejects.toThrow(
    "No public depots support the selected platform",
  );
});
test("missing or empty depot licenses keep all otherwise eligible depots", async () => {
  expect(await licensedDepotIds()).toEqual(["10", "12"]);
  expect(await licensedDepotIds([])).toEqual(["10", "12"]);
});
test("a depot named after another app is kept without its own depot license", async () => {
  // BioShock Remastered: depot 1523211 names app 1523210 and lists its own manifest.
  const selected = await resolveDepots(
    "1",
    { ...info, depots: { ...info.depots, "14": { depotfromapp: "5", manifests: { public: "104" } } } },
    "linux",
    "64",
    "english",
    async () => {
      throw Error("unexpected");
    },
    new Set(),
    new Set(["1"]),
    false,
    new Set(["10"]),
  );
  expect(selected.map((d) => d.depotId)).toEqual(["10", "14"]);
});
test("a depot fetched from another app still needs this account's depot license", async () => {
  // Half-Life 2: Demo: every depot names app 220 and lists no manifest of its own.
  const selected = await resolveDepots(
    "1",
    { ...info, depots: { ...info.depots, "15": { depotfromapp: "5" } } },
    "linux",
    "64",
    "english",
    async () => {
      throw Error("unexpected");
    },
    new Set(),
    new Set(["1"]),
    false,
    new Set(["10"]),
  );
  expect(selected.map((d) => d.depotId)).toEqual(["10"]);
});
test("DLC requires both the app and depot licenses", async () => {
  expect(await licensedDepotIds(["10", "13"])).toEqual(["10"]);
  expect(await licensedDepotIds(["10"], ["1", "2"])).toEqual(["10"]);
  expect(await licensedDepotIds(["10", "13"], ["1", "2"])).toEqual(["10", "13"]);
});
test("a depot from another app that lists its own public manifest needs no lookup of that app", async () => {
  const own = {
    ...info,
    depots: {
      "12": {
        depotfromapp: "2",
        config: { oslist: "windows" },
        manifests: { public: { gid: "222", size: "80" } },
      },
      branches: { public: { buildid: "1" } },
    },
  };
  expect(
    await resolveDepots("1", own as any, "windows", "64", "english", async () => ({
      depots: {},
    })),
  ).toEqual([{ appId: "1", depotId: "12", manifestId: "222", size: 80 }]);
});
test("launch metadata uses owned app info and official portrait/hero artwork", () => {
  const game = toGame("1", info as any);
  expect(game.cover_url).toContain("/1/library_600x900.jpg");
  expect(game.background_url).toContain("/1/library_hero.jpg");
  expect(game.platform).toBe("linux");
  expect(game.launch_configs[0].executable).toBe("bin/game");
  expect(
    steamManifest("1", "Fixture", "Fixture", "42", 5, "7656", [
      { appId: "1", depotId: "10", manifestId: "100", size: 5 },
    ]),
  ).toContain('"manifest"\t\t"100"');
});
test("install resumes verified chunks, repairs corruption, preserves saves and rejects external installs", async () => {
  const root = await fixture();
  const store = await StateStore.open(join(root, "private"));
  const path = join(root, "library", "steamapps", "common", "Fixture");
  let downloads = 0;
  const manifest = {
    files: [
      {
        filename: "bin/game",
        size: "5",
        flags: 32,
        sha_content: hash("hello"),
        chunks: [{ sha: hash("hello"), offset: "0", cb_original: 5 }],
      },
    ],
  };
  const source: any = {
    appInfo: async () => licenseInfo,
    ownedDepots: async () => ["10"],
    manifest: async (_app: string, depot: string) => {
      expect(depot).toBe("10");
      return manifest;
    },
    chunk: async () => {
      downloads++;
      return Buffer.from("hello");
    },
    owned: async () => ["1"],
    steamId: () => "7656",
  };
  const installer = new Installer(store, source, async () => false);
  const controller = new AbortController();
  await installer.install("1", path, "linux", controller.signal, () => {});
  expect(downloads).toBe(1);
  expect(await readFile(join(path, "bin/game"), "utf8")).toBe("hello");
  expect((await stat(join(path, "bin/game"))).mode & 0o111).toBe(0o111);
  await mkdir(join(path, "saves"));
  await writeFile(join(path, "saves/progress"), "newer");
  await installer.install("1", path, "linux", controller.signal, () => {});
  expect(downloads).toBe(1);
  await writeFile(join(path, "bin/game"), "wrong");
  await installer.install("1", path, "linux", controller.signal, () => {});
  expect(downloads).toBe(2);
  await installer.uninstall("1");
  expect(await readFile(join(path, "saves/progress"), "utf8")).toBe("newer");
  // Kept files keep the record, so the folder is not taken for someone else's.
  expect((await store.installs())["1"]?.pending).toBe(true);
  await expect(readFile(join(path, "bin/game"))).rejects.toThrow();
  const other = join(root, "library", "steamapps", "common", "Other");
  await mkdir(other);
  await writeFile(join(other, "save"), "unrelated");
  await expect(
    installer.install("1", other, "linux", controller.signal, () => {}),
  ).rejects.toThrow();
});
test("cancel retains verified chunks and prevents ready manifest publication", async () => {
  const root = await fixture();
  const store = await StateStore.open(join(root, "private"));
  const path = join(root, "library", "steamapps", "common", "Fixture");
  const controller = new AbortController();
  let downloads = 0;
  const source: any = {
    appInfo: async () => info,
    owned: async () => ["1"],
    steamId: () => "7656",
    manifest: async () => ({
      files: [
        {
          filename: "game",
          size: "10",
          sha_content: hash("helloworld"),
          chunks: [
            { sha: hash("hello"), offset: "0", cb_original: 5 },
            { sha: hash("world"), offset: "5", cb_original: 5 },
          ],
        },
      ],
    }),
    chunk: async (_a: string, _d: string, sha: string) => {
      downloads++;
      requested.push(sha);
      if (sha === hash("hello")) return Buffer.from("hello");
      // Chunks are fetched in parallel: cancel while "world" is in flight.
      if (!controller.signal.aborted) {
        await new Promise((r) => setTimeout(r, 20));
        controller.abort();
      }
      return Buffer.from("world");
    },
  };
  const requested: string[] = [];
  const installer = new Installer(store, source, async () => false);
  await expect(
    installer.install("1", path, "linux", controller.signal, () => {}),
  ).rejects.toThrow("cancelled");
  await expect(
    readFile(join(root, "library/steamapps/appmanifest_1.acf")),
  ).rejects.toThrow();
  await installer.install(
    "1",
    path,
    "linux",
    new AbortController().signal,
    () => {},
  );
  expect(downloads).toBe(3);
  expect(requested.filter((sha) => sha === hash("hello")).length).toBe(1);
  expect(await readFile(join(path, "game"), "utf8")).toBe("helloworld");
});
test("Steam running, modified owned files and symlinks prevent unsafe uninstall", async () => {
  const root = await fixture();
  const store = await StateStore.open(join(root, "private"));
  const path = join(root, "library/steamapps/common/Fixture");
  await mkdir(path, { recursive: true });
  await writeFile(join(path, "game"), "changed");
  await store.saveInstall({
    appId: "1",
    installDir: path,
    platform: "linux",
    version: "1",
    files: [{ path: "game", sha1: hash("original") }],
    depots: [],
  });
  await expect(
    new Installer(store, {} as any, async () => true).uninstall("1"),
  ).rejects.toThrow("Steam");
  await new Installer(store, {} as any, async () => false).uninstall("1");
  expect(await readFile(join(path, "game"), "utf8")).toBe("changed");
});
test("protocol handles cancel concurrently and only emits sanitized errors", async () => {
  const output: any[] = [];
  const protocol = new Protocol(
    async (op, p, signal) => {
      if (op === "wait") {
        await new Promise<void>((resolve) =>
          signal.addEventListener("abort", () => resolve(), { once: true }),
        );
        throw new Error("Bearer private-token password=pw");
      }
      return { connected: false };
    },
    (line) => output.push(JSON.parse(line)),
  );
  const waiting = protocol.accept(
    JSON.stringify({ id: "one", operation: "wait", payload: {} }),
  );
  await protocol.accept(
    JSON.stringify({
      id: "two",
      operation: "cancel",
      payload: { request_id: "one" },
    }),
  );
  await waiting;
  expect(output.find((r) => r.id === "two").ok).toBe(true);
  expect(JSON.stringify(output)).not.toContain("private-token");
  expect(output.find((r) => r.id === "one").error).toBe("Operation cancelled");
  await protocol.accept('{"id":"bad","operation":"status","payload":[]}');
  expect(output.at(-1).ok).toBe(false);
});
test("new downloads are allowed while Steam is running and externally changed manifests are preserved", async () => {
  const root = await fixture(),
    store = await StateStore.open(join(root, "private")),
    path = join(root, "library/steamapps/common/Fixture");
  const source: any = {
    appInfo: async () => info,
    owned: async () => ["1"],
    steamId: () => "7656",
    manifest: async () => ({
      files: [
        {
          filename: "game",
          size: "5",
          sha_content: hash("hello"),
          chunks: [{ sha: hash("hello"), offset: "0", cb_original: 5 }],
        },
      ],
    }),
    chunk: async () => Buffer.from("hello"),
  };
  const installer = new Installer(store, source, async () => true);
  await installer.install(
    "1",
    path,
    "linux",
    new AbortController().signal,
    () => {},
  );
  const manifest = join(root, "library/steamapps/appmanifest_1.acf");
  await writeFile(manifest, "Steam changed this");
  await expect(
    new Installer(store, source, async () => false).uninstall("1"),
  ).rejects.toThrow("Steam changed");
  expect(await readFile(manifest, "utf8")).toBe("Steam changed this");
});
test("restart recovers abandoned helper locks without touching live writers", async () => {
  const root = await fixture(),
    store = await StateStore.open(root);
  await writeFile(join(root, "helper.lock"), "2147483647");
  const unlock = await store.lock("helper");
  await expect(store.lock("helper")).rejects.toThrow("in use");
  await unlock();
});
test("depot hash failures never publish ready state", async () => {
  const root = await fixture(),
    store = await StateStore.open(join(root, "private")),
    path = join(root, "library/steamapps/common/Fixture");
  const source: any = {
    appInfo: async () => info,
    owned: async () => ["1"],
    steamId: () => "7656",
    manifest: async () => ({
      files: [
        {
          filename: "game",
          size: "5",
          sha_content: hash("hello"),
          chunks: [{ sha: hash("hello"), offset: "0", cb_original: 5 }],
        },
      ],
    }),
    chunk: async () => Buffer.from("wrong"),
  };
  await expect(
    new Installer(store, source, async () => false).install(
      "1",
      path,
      "linux",
      new AbortController().signal,
      () => {},
    ),
  ).rejects.toThrow("checksum");
  await expect(
    readFile(join(root, "library/steamapps/appmanifest_1.acf")),
  ).rejects.toThrow();
  expect((await store.installs())["1"].pending).toBe(true);
});
test("launch paths cannot escape an installation and uninstalled size uses selected public depots", () => {
  expect(toGame("1", info as any).install_size).toBe(5);
  const bad = {
    ...info,
    config: {
      launch: {
        "0": { executable: "../../outside", config: { oslist: "linux" } },
      },
    },
  };
  const record: any = {
    appId: "1",
    installDir: "/tmp/steamapps/common/Fixture",
    platform: "linux",
    version: "1",
    files: [],
    depots: [],
  };
  expect(toGame("1", bad, record).launch).toBeUndefined();
});
test("publication journal recovers a partially published installation after restart", async () => {
  const root = await fixture(),
    store = await StateStore.open(join(root, "private")),
    path = join(root, "library/steamapps/common/Fixture");
  await mkdir(path, { recursive: true });
  await writeFile(join(path, "game"), "hello");
  await store.saveInstall({
    appId: "1",
    installDir: path,
    platform: "linux",
    version: "",
    files: [],
    depots: [],
    pending: true,
  });
  await writeFile(
    join(path, ".mygs-publish.json"),
    JSON.stringify({
      appId: "1",
      installDir: path,
      platform: "linux",
      version: "42",
      files: [{ path: "game", sha1: hash("hello") }],
      depots: [],
      pending: true,
    }),
  );
  const source: any = {
    appInfo: async () => info,
    owned: async () => ["1"],
    steamId: () => "7656",
    manifest: async () => ({
      files: [
        {
          filename: "game",
          size: "5",
          sha_content: hash("hello"),
          chunks: [{ sha: hash("hello"), offset: "0", cb_original: 5 }],
        },
      ],
    }),
    chunk: async () => {
      throw Error("already downloaded");
    },
  };
  expect(
    (
      await new Installer(store, source, async () => false).install(
        "1",
        path,
        "linux",
        new AbortController().signal,
        () => {},
      )
    ).installed,
  ).toBe(true);
});
test("verified final files are never replaced by stale staging data", async () => {
  const root = await fixture(),
    store = await StateStore.open(join(root, "private")),
    path = join(root, "library/steamapps/common/Fixture");
  const source: any = {
    appInfo: async () => info,
    owned: async () => ["1"],
    steamId: () => "7656",
    manifest: async () => ({
      files: [
        {
          filename: "game",
          size: "5",
          sha_content: hash("hello"),
          chunks: [{ sha: hash("hello"), offset: "0", cb_original: 5 }],
        },
      ],
    }),
    chunk: async () => Buffer.from("hello"),
  };
  const installer = new Installer(store, source, async () => false);
  await installer.install(
    "1",
    path,
    "linux",
    new AbortController().signal,
    () => {},
  );
  await mkdir(join(path, ".mygs-partial"));
  await writeFile(join(path, ".mygs-partial/game"), "stale");
  await installer.install(
    "1",
    path,
    "linux",
    new AbortController().signal,
    () => {},
  );
  expect(await readFile(join(path, "game"), "utf8")).toBe("hello");
  await installer.uninstall("1");
  await installer.install(
    "1",
    path,
    "linux",
    new AbortController().signal,
    () => {},
  );
  expect(await readFile(join(path, "game"), "utf8")).toBe("hello");
});
test("shared installations remain explicit prerequisites instead of being merged into a game", async () => {
  const shared = {
    ...info,
    depots: {
      ...info.depots,
      "12": {
        depotfromapp: "228980",
        sharedinstall: "1",
        config: { oslist: "windows" },
      },
    },
  };
  expect(
    (
      await resolveDepots(
        "1",
        shared as any,
        "windows",
        "64",
        "english",
        async () => {
          throw Error("must not merge shared installation");
        },
      )
    ).map((d) => d.depotId),
  ).toEqual(["11"]);
  expect(toGame("1", { ...shared, common: { oslist: "windows" } }).required_prerequisites).toContain(
    "steam_shared_app:228980",
  );
});
test("Rayman Legends Retold's install record is launch-ready: its script runs and shared apps are skipped", async () => {
  const root = await fixture();
  await writeFile(join(root, "RaymanLegendsRetold_steam.exe"), "game");
  const shared = (app: string) => ({
    config: { oslist: "windows" },
    depotfromapp: app,
    sharedinstall: "1",
  });
  const rayman = {
    ...info,
    common: { ...info.common, oslist: "windows" },
    config: {
      launch: {
        "0": {
          executable: "RaymanLegendsRetold_steam.exe",
          arguments: "-dx12 -uplay_steam_mode -upc_ucs_mode ",
          type: "default",
        },
      },
    },
    depots: {
      "228983": shared("228980"),
      "228985": shared("228980"),
      "228988": shared("228980"),
      "228990": shared("228980"),
      "4099821": { depotfromapp: "4099820", sharedinstall: "1" },
    },
  };
  const record: any = {
    appId: "4084710",
    installDir: root,
    platform: "windows",
    version: "1",
    files: [],
    depots: [],
    requiredPrerequisites: ["installscript.vdf"],
  };
  const game = toGame("4084710", rayman as any, record);
  expect(game.launch_readiness).toBe("ready");
  expect(game.install_scripts).toEqual(["installscript.vdf"]);
  expect(new Set(game.required_prerequisites)).toEqual(
    new Set(["steam_shared_app:228980", "steam_shared_app:4099820"]),
  );
});
test("published ACF crash recovery requires Steam idle before changing registered files", async () => {
  const root = await fixture(),
    store = await StateStore.open(join(root, "private")),
    path = join(root, "library/steamapps/common/Fixture");
  const source: any = {
    appInfo: async () => info,
    owned: async () => ["1"],
    steamId: () => "7656",
    manifest: async () => ({
      files: [
        {
          filename: "game",
          size: "5",
          sha_content: hash("hello"),
          chunks: [{ sha: hash("hello"), offset: "0", cb_original: 5 }],
        },
      ],
    }),
    chunk: async () => Buffer.from("hello"),
  };
  const save = store.saveInstall.bind(store);
  let fail = true;
  store.saveInstall = async (record) => {
    if (!record.pending && fail) {
      fail = false;
      throw Error("simulated crash after ACF publication");
    }
    await save(record);
  };
  await expect(
    new Installer(store, source, async () => false).install(
      "1",
      path,
      "linux",
      new AbortController().signal,
      () => {},
    ),
  ).rejects.toThrow("simulated crash");
  await expect(
    new Installer(store, source, async () => true).install(
      "1",
      path,
      "linux",
      new AbortController().signal,
      () => {},
    ),
  ).rejects.toThrow("Close Steam");
  expect(
    (
      await new Installer(store, source, async () => false).install(
        "1",
        path,
        "linux",
        new AbortController().signal,
        () => {},
      )
    ).installed,
  ).toBe(true);
});
test("uninstall recovery can finish after ACF deletion without deleting preserved saves", async () => {
  const root = await fixture(),
    store = await StateStore.open(join(root, "private")),
    path = join(root, "library/steamapps/common/Fixture");
  const source: any = {
    appInfo: async () => info,
    owned: async () => ["1"],
    steamId: () => "7656",
    manifest: async () => ({
      files: [
        {
          filename: "game",
          size: "5",
          sha_content: hash("hello"),
          chunks: [{ sha: hash("hello"), offset: "0", cb_original: 5 }],
        },
      ],
    }),
    chunk: async () => Buffer.from("hello"),
  };
  const installer = new Installer(store, source, async () => false);
  await installer.install(
    "1",
    path,
    "linux",
    new AbortController().signal,
    () => {},
  );
  await writeFile(join(path, "save"), "progress");
  const save = store.saveInstall.bind(store);
  let fail = true;
  store.saveInstall = async (record) => {
    if (record.pending && !record.manifestHash && fail) {
      fail = false;
      throw Error("simulated crash after ACF deletion");
    }
    await save(record);
  };
  await expect(installer.uninstall("1")).rejects.toThrow("simulated crash");
  expect((await installer.uninstall("1")).uninstalled).toBe(true);
  expect(await readFile(join(path, "save"), "utf8")).toBe("progress");
});
test("an uninstall that keeps no files leaves no record behind", async () => {
  const root = await fixture(),
    store = await StateStore.open(join(root, "private")),
    path = join(root, "library/steamapps/common/Fixture");
  const source: any = {
    appInfo: async () => info,
    owned: async () => ["1"],
    steamId: () => "7656",
    manifest: async () => ({
      files: [
        {
          filename: "game",
          size: "5",
          sha_content: hash("hello"),
          chunks: [{ sha: hash("hello"), offset: "0", cb_original: 5 }],
        },
      ],
    }),
    chunk: async () => Buffer.from("hello"),
  };
  const installer = new Installer(store, source, async () => false);
  await installer.install(
    "1",
    path,
    "linux",
    new AbortController().signal,
    () => {},
  );
  await mkdir(join(path, "dumpCrash/empty"), { recursive: true });
  await mkdir(join(path, "_TempData"));
  await installer.uninstall("1");
  expect(await exists(path)).toBe(false);
  // A repeat (a retry after the library save failed) still succeeds before the record is dropped.
  expect(await installer.uninstall("1")).toEqual({
    uninstalled: true,
    preserved_saves: true,
  });
  await installer.dropUninstalled("1");
  expect((await store.installs())["1"]).toBeUndefined();
});
async function installedGame() {
  const root = await fixture(),
    store = await StateStore.open(join(root, "private")),
    path = join(root, "library/steamapps/common/1");
  const source: any = {
    appInfo: async () => info,
    owned: async () => ["1"],
    steamId: () => "7656",
    manifest: async () => ({
      files: [
        {
          filename: "game",
          size: "5",
          sha_content: hash("hello"),
          chunks: [{ sha: hash("hello"), offset: "0", cb_original: 5 }],
        },
      ],
    }),
    chunk: async () => Buffer.from("hello"),
  };
  const installer = new Installer(store, source, async () => false);
  await installer.install(
    "1",
    path,
    "linux",
    new AbortController().signal,
    () => {},
  );
  return { root, store, path, installer };
}
test("an uninstall that keeps a file the game wrote drops its record and keeps the file", async () => {
  const { root, store, path, installer } = await installedGame();
  await mkdir(join(root, "outside/empty"), { recursive: true });
  await symlink(join(root, "outside"), join(path, "link"));
  await mkdir(join(path, "_TempData/empty"), { recursive: true });
  await writeFile(join(path, "_TempData/x"), "game data");
  await installer.uninstall("1");
  expect(await readFile(join(path, "_TempData/x"), "utf8")).toBe("game data");
  expect(await exists(join(path, "_TempData/empty"))).toBe(false);
  expect(await exists(join(path, "link/empty"))).toBe(true);
  // A repeat (a retry after the library save failed) still succeeds before the record is dropped.
  expect(await installer.uninstall("1")).toEqual({
    uninstalled: true,
    preserved_saves: true,
  });
  await installer.dropUninstalled("1");
  expect((await store.installs())["1"]).toBeUndefined();
});
test("a download reuses an app ID folder only without the Steam manifest", async () => {
  const { root, path, installer } = await installedGame();
  const acf = join(root, "library/steamapps/appmanifest_1.acf");
  const manifest = await readFile(acf);
  await installer.uninstall("1");
  await installer.dropUninstalled("1");
  const install = () =>
    installer.install("1", path, "linux", new AbortController().signal, () => {});
  await writeFile(path, "file");
  await expect(install()).rejects.toThrow("not managed by MyGS");
  await rm(path);
  await mkdir(path);
  await writeFile(join(path, "cache"), "game data");
  await writeFile(acf, manifest);
  await expect(install()).rejects.toThrow("not managed by MyGS");
  await rm(acf);
  await install();
  expect(await readFile(join(path, "game"), "utf8")).toBe("hello");
  expect(await readFile(join(path, "cache"), "utf8")).toBe("game data");
});
test("launch readiness requires existing executable and working directory and recommendations are not requirements", async () => {
  const root = await fixture();
  await mkdir(join(root, "bin"));
  await writeFile(join(root, "bin/game"), "game");
  const record: any = {
    appId: "1",
    installDir: root,
    platform: "windows",
    version: "1",
    files: [],
    depots: [],
  };
  const launchInfo = {
    ...info,
    common: {
      ...info.common,
      steam_deck_compatibility: {
        configuration: { recommended_runtime: "proton-stable" },
      },
    },
    config: {
      launch: {
        "0": {
          executable: "bin/game",
          workingdir: "missing",
          config: { oslist: "windows" },
        },
      },
    },
  };
  expect(toGame("1", launchInfo, record).launch_readiness).toBe(
    "requires_prerequisites",
  );
  expect(toGame("1", launchInfo, record).required_runtime).toBeUndefined();
  expect(toGame("1", launchInfo, record).recommended_runtime).toBe(
    "proton-stable",
  );
  await mkdir(join(root, "missing"));
  expect(toGame("1", launchInfo, record).launch_readiness).toBe("ready");
  await rm(join(root, "bin/game"));
  expect(toGame("1", launchInfo, record).launch_readiness).toBe(
    "requires_prerequisites",
  );
});
test("install scripts are steps to run, not prerequisites that block the launch", async () => {
  const root = await fixture();
  await writeFile(join(root, "game.exe"), "game");
  const record: any = {
    appId: "1",
    installDir: root,
    platform: "windows",
    version: "1",
    files: [],
    depots: [],
    requiredPrerequisites: ["installscript.vdf"],
  };
  const scripted = {
    ...info,
    config: {
      installscript: "_CommonRedist\\installscript.vdf",
      launch: { "0": { executable: "game.exe", config: { oslist: "windows" } } },
    },
  };
  const game = toGame("1", scripted as any, record);
  expect(game.launch_readiness).toBe("ready");
  expect(game.required_prerequisites).toEqual([]);
  expect(game.install_scripts).toEqual([
    "installscript.vdf",
    "_CommonRedist/installscript.vdf",
  ]);
});
test("verify repairs installed manifests without silently upgrading the installed build", async () => {
  const root = await fixture(),
    store = await StateStore.open(join(root, "private")),
    path = join(root, "library/steamapps/common/Fixture");
  let latest: any = info;
  const manifests: string[] = [];
  const source: any = {
    appInfo: async () => latest,
    owned: async () => ["1"],
    steamId: () => "7656",
    manifest: async (_a: string, _d: string, mid: string) => {
      manifests.push(mid);
      const text = mid === "100" ? "hello" : "world";
      return {
        files: [
          {
            filename: "game",
            size: "5",
            sha_content: hash(text),
            chunks: [{ sha: hash(text), offset: "0", cb_original: 5 }],
          },
        ],
      };
    },
    chunk: async (_a: string, _d: string, sha: string) =>
      Buffer.from(sha === hash("hello") ? "hello" : "world"),
  };
  const installer = new Installer(store, source, async () => false);
  await installer.install(
    "1",
    path,
    "linux",
    new AbortController().signal,
    () => {},
  );
  latest = {
    ...info,
    depots: {
      "10": {
        config: { oslist: "linux" },
        manifests: { public: { gid: "200", size: "5" } },
      },
      branches: { public: { buildid: "43" } },
    },
  };
  await writeFile(join(path, "game"), "wrong");
  const verified = await installer.install(
    "1",
    path,
    "linux",
    new AbortController().signal,
    () => {},
    "verify",
  );
  expect(verified.version).toBe("42");
  expect(verified.available_version).toBe("43");
  expect(manifests.at(-1)).toBe("100");
  expect(await readFile(join(path, "game"), "utf8")).toBe("hello");
  expect(
    (
      await installer.install(
        "1",
        path,
        "linux",
        new AbortController().signal,
        () => {},
        "update",
      )
    ).version,
  ).toBe("43");
  expect(await readFile(join(path, "game"), "utf8")).toBe("world");
});
test("benign Steam ACF metadata changes reconcile without adopting external content updates", async () => {
  const { reconcileRegistration } = await import("../src/registration");
  const root = await fixture(),
    store = await StateStore.open(join(root, "private")),
    path = join(root, "library/steamapps/common/Fixture");
  await mkdir(path, { recursive: true });
  const depots = [{ appId: "1", depotId: "10", manifestId: "100", size: 5 }];
  const acf = steamManifest("1", "Fixture", "Fixture", "42", 5, "7656", depots);
  const record: any = {
    appId: "1",
    installDir: path,
    platform: "linux",
    version: "42",
    files: [],
    depots,
    manifestHash: hash(acf),
    pending: false,
  };
  await store.saveInstall(record);
  const acfPath = join(root, "library/steamapps/appmanifest_1.acf");
  const played = acf.replace(
    '"StateFlags"',
    '"LastPlayed" "123456"\n\t"StateFlags"',
  );
  await writeFile(acfPath, played);
  const reconciled = await reconcileRegistration(store, record);
  expect(reconciled.manifestHash).toBe(hash(played));
  expect(await readFile(acfPath, "utf8")).toBe(played);
  const updated = played.replace('"42"', '"43"');
  await writeFile(acfPath, updated);
  expect((await reconcileRegistration(store, reconciled)).manifestHash).toBe(
    hash(played),
  );
  expect((await store.installs())["1"].version).toBe("42");
});
test("helper-owned interrupted partial ACF is recovered only while Steam is idle", async () => {
  const root = await fixture(),
    store = await StateStore.open(join(root, "private")),
    path = join(root, "library/steamapps/common/Fixture");
  await mkdir(path, { recursive: true });
  await writeFile(join(path, "game"), "hello");
  const depots = [{ appId: "1", depotId: "10", manifestId: "100", size: 5 }],
    acf = steamManifest("1", "Fixture", "Fixture", "42", 5, "7656", depots),
    partial = acf.slice(0, 40),
    acfPath = join(root, "library/steamapps/appmanifest_1.acf");
  const record: any = {
    appId: "1",
    installDir: path,
    platform: "linux",
    version: "",
    files: [],
    depots: [],
    pending: true,
  };
  await store.saveInstall(record);
  await writeFile(acfPath, partial);
  await writeFile(
    join(path, ".mygs-publish.json"),
    JSON.stringify({
      ...record,
      version: "42",
      files: [{ path: "game", sha1: hash("hello") }],
      depots,
      manifestHash: hash(acf),
      manifestContent: acf,
    }),
  );
  const source: any = {
    appInfo: async () => info,
    owned: async () => ["1"],
    steamId: () => "7656",
    manifest: async () => ({
      files: [
        {
          filename: "game",
          size: "5",
          sha_content: hash("hello"),
          chunks: [{ sha: hash("hello"), offset: "0", cb_original: 5 }],
        },
      ],
    }),
    chunk: async () => {
      throw Error("existing verified content should be reused");
    },
  };
  await expect(
    new Installer(store, source, async () => true).install(
      "1",
      path,
      "linux",
      new AbortController().signal,
      () => {},
    ),
  ).rejects.toThrow("Close Steam");
  expect(await readFile(acfPath, "utf8")).toBe(partial);
  expect(
    (
      await new Installer(store, source, async () => false).install(
        "1",
        path,
        "linux",
        new AbortController().signal,
        () => {},
      )
    ).installed,
  ).toBe(true);
  expect(await readFile(acfPath, "utf8")).toBe(acf);
});
test("update publication recovery restores launch metadata and prerequisites for the published build before Verify", async () => {
  const root = await fixture(),
    store = await StateStore.open(join(root, "private")),
    path = join(root, "library/steamapps/common/Fixture");
  const makeInfo = (build: string, manifest: string, executable: string) => ({
    ...info,
    config: {
      launch: {
        "0": { executable, config: { oslist: "linux", osarch: "64" } },
      },
    },
    depots: {
      "10": {
        config: { oslist: "linux" },
        manifests: { public: { gid: manifest, size: "5" } },
      },
      branches: { public: { buildid: build } },
    },
  });
  let current = makeInfo("42", "100", "oldgame");
  const contents: Record<string, string> = {
    [hash("hello")]: "hello",
    [hash("world")]: "world",
    [hash("setup")]: "setup",
  };
  const file = (filename: string, text: string, flags: number) => ({
    filename,
    size: String(text.length),
    flags,
    sha_content: hash(text),
    chunks: [{ sha: hash(text), offset: "0", cb_original: text.length }],
  });
  const source: any = {
    appInfo: async () => current,
    owned: async () => ["1"],
    steamId: () => "7656",
    manifest: async (_app: string, _depot: string, manifest: string) => ({
      files:
        manifest === "100"
          ? [file("oldgame", "hello", 32), file("oldsetup.sh", "setup", 256)]
          : [file("newgame", "world", 32)],
    }),
    chunk: async (_app: string, _depot: string, sha: string) =>
      Buffer.from(contents[sha]),
  };
  const installer = new Installer(store, source, async () => false);
  await installer.install(
    "1",
    path,
    "linux",
    new AbortController().signal,
    () => {},
  );
  expect((await store.installs())["1"].requiredPrerequisites).toEqual([
    "oldsetup.sh",
  ]);
  current = makeInfo("43", "200", "newgame");
  const save = store.saveInstall.bind(store);
  let fail = true;
  store.saveInstall = async (record) => {
    if (!record.pending && record.version === "43" && fail) {
      fail = false;
      throw Error("simulated update crash after ACF publication");
    }
    await save(record);
  };
  await expect(
    installer.install(
      "1",
      path,
      "linux",
      new AbortController().signal,
      () => {},
      "update",
    ),
  ).rejects.toThrow("simulated update crash");
  const journal = JSON.parse(
    await readFile(join(path, ".mygs-publish.json"), "utf8"),
  );
  expect(journal.launchInfo.config.launch["0"].executable).toBe("newgame");
  expect(journal.requiredPrerequisites).toEqual([]);
  const verified = await installer.install(
    "1",
    path,
    "linux",
    new AbortController().signal,
    () => {},
    "verify",
  );
  expect(verified.version).toBe("43");
  expect(verified.launch.executable).toBe(join(path, "newgame"));
  expect(verified.launch_readiness).toBe("ready");
  expect(verified.required_prerequisites).toEqual([]);
  expect(
    (await store.installs())["1"].launchInfo?.config.launch["0"].executable,
  ).toBe("newgame");
});
test("managed metadata reports private registration ownership separately from install state", () => {
  expect(toGame("1", info).managed).toBe(false);
  const record: any = {
    appId: "1",
    installDir: "/tmp/steamapps/common/Fixture",
    platform: "linux",
    version: "42",
    files: [],
    depots: [],
    pending: true,
  };
  expect(toGame("1", info, record).managed).toBe(true);
  expect(toGame("1", info, record).installed).toBe(false);
});

test("depot language is explicit and unsupported language requires a user choice", () => {
  const localized = {
    depots: {
      "10": { config: { oslist: "windows", language: "english" } },
      "11": { config: { oslist: "windows", language: "french" } },
    },
  };
  expect(chooseDepotLanguage(localized, "windows", "64", "french")).toBe(
    "french",
  );
  expect(() =>
    chooseDepotLanguage(localized, "windows", "64", "german"),
  ).toThrow("english, french");
  expect(chooseDepotLanguage({ depots: {} }, "linux", "64", "arabic")).toBe(
    "arabic",
  );
});

test("localized install and later Verify keep the selected depot and launch language", async () => {
  const root = await fixture();
  const store = await StateStore.open(root);
  const localized = {
    common: { name: "Localized fixture", oslist: "linux" },
    config: {
      launch: {
        "0": {
          executable: "game",
          config: { oslist: "linux", language: "french" },
        },
      },
    },
    depots: {
      "10": {
        config: { oslist: "linux", language: "english" },
        manifests: { public: { gid: "100", size: "5" } },
      },
      "11": {
        config: { oslist: "linux", language: "french" },
        manifests: { public: { gid: "101", size: "5" } },
      },
      branches: { public: { buildid: "1" } },
    },
  };
  const requested: string[] = [];
  const source: any = {
    appInfo: async () => localized,
    owned: async () => ["1"],
    steamId: () => "7656",
    manifest: async (_app: string, depot: string) => {
      requested.push(depot);
      return {
        files: [
          {
            filename: "game",
            size: "5",
            sha_content: hash("hello"),
            chunks: [{ sha: hash("hello"), offset: "0", cb_original: 5 }],
          },
        ],
      };
    },
    chunk: async () => Buffer.from("hello"),
  };
  const installer = new Installer(store, source, async () => false);
  const destination = join(root, "library/steamapps/common/Fixture");
  await installer.install(
    "1",
    destination,
    "linux",
    new AbortController().signal,
    () => {},
    "install",
    "french",
  );
  expect(requested).toEqual(["11"]);
  expect((await store.installs())["1"].language).toBe("french");
  expect(
    await readFile(join(root, "library/steamapps/appmanifest_1.acf"), "utf8"),
  ).toContain('"language"\t\t"french"');
  requested.length = 0;
  await installer.install(
    "1",
    destination,
    "linux",
    new AbortController().signal,
    () => {},
    "verify",
  );
  expect(requested).toEqual(["11"]);
  expect((await store.installs())["1"].language).toBe("french");
});

test("install reports preparation before network waits and verified byte progress", async () => {
  const root = await fixture();
  const store = await StateStore.open(join(root, "private"));
  const events: any[] = [];
  const source: any = {
    owned: async () => ["1"],
    appInfo: async () => {
      expect(events.at(-1)?.message).toBe("Fetching game metadata");
      return info;
    },
    steamId: () => "7656",
    manifest: async () => {
      expect(events.at(-1)?.message).toBe("Fetching depot manifests");
      return {
        files: [
          {
            filename: "bin/game",
            size: "5",
            flags: 32,
            sha_content: hash("hello"),
            chunks: [{ sha: hash("hello"), offset: "0", cb_original: 5 }],
          },
        ],
      };
    },
    chunk: async () => Buffer.from("hello"),
  };
  await new Installer(store, source, async () => false).install(
    "1",
    join(root, "library/steamapps/common/Fixture"),
    "linux",
    new AbortController().signal,
    (progress, message, details) => events.push({ progress, message, details }),
  );
  expect(events[0].message).toBe("Checking game ownership");
  const downloaded = events.find((event) => event.message === "Downloading");
  expect(downloaded.details).toMatchObject({
    downloaded_bytes: 5,
    total_bytes: 5,
  });
  expect(events.map((event) => event.message)).toContain(
    "Publishing installation",
  );
  expect(events.at(-1).message).toBe("Installed");
});

test("native launch metadata restores execute permission for a Linux .exe with no depot executable flag", async () => {
  const root = await fixture();
  const store = await StateStore.open(join(root, "private"));
  const path = join(root, "library/steamapps/common/Fixture");
  const nativeInfo = structuredClone(info);
  nativeInfo.config.launch["0"].executable = "3dSen.exe";
  let downloads = 0;
  const manifest = {
    files: [
      {
        filename: "3dSen.exe",
        size: "5",
        flags: 0,
        sha_content: hash("hello"),
        chunks: [{ sha: hash("hello"), offset: "0", cb_original: 5 }],
      },
      {
        filename: "data.bin",
        size: "5",
        flags: 0,
        sha_content: hash("hello"),
        chunks: [{ sha: hash("hello"), offset: "0", cb_original: 5 }],
      },
    ],
  };
  const source: any = {
    appInfo: async () => nativeInfo,
    owned: async () => ["1"],
    steamId: () => "7656",
    manifest: async () => manifest,
    chunk: async () => {
      downloads++;
      return Buffer.from("hello");
    },
  };
  const installer = new Installer(store, source, async () => false);
  const signal = new AbortController().signal;
  const game = await installer.install("1", path, "linux", signal, () => {});
  expect(game.launch_readiness).toBe("ready");
  expect(game.launch.executable).toBe(join(path, "3dSen.exe"));
  expect((await stat(join(path, "3dSen.exe"))).mode & 0o111).toBe(0o111);
  expect((await stat(join(path, "data.bin"))).mode & 0o111).toBe(0);
  const { chmod } = await import("node:fs/promises");
  for (const mode of ["update", "verify"] as const) {
    await chmod(join(path, "3dSen.exe"), 0o644);
    const repaired = await installer.install(
      "1",
      path,
      "linux",
      signal,
      () => {},
      mode,
    );
    expect(repaired.launch_readiness).toBe("ready");
    expect((await stat(join(path, "3dSen.exe"))).mode & 0o111).toBe(0o111);
  }
  expect(downloads).toBe(2);
});

test("verify restores a pinned depot executable flag even when the file checksum already matches", async () => {
  const root = await fixture();
  const store = await StateStore.open(join(root, "private"));
  const path = join(root, "library/steamapps/common/Fixture");
  const source: any = {
    appInfo: async () => info,
    owned: async () => ["1"],
    steamId: () => "7656",
    manifest: async () => ({
      files: [
        {
          filename: "bin/game",
          size: "5",
          flags: 32,
          sha_content: hash("hello"),
          chunks: [{ sha: hash("hello"), offset: "0", cb_original: 5 }],
        },
      ],
    }),
    chunk: async () => Buffer.from("hello"),
  };
  const installer = new Installer(store, source, async () => false);
  const signal = new AbortController().signal;
  await installer.install("1", path, "linux", signal, () => {});
  const { chmod } = await import("node:fs/promises");
  await chmod(join(path, "bin/game"), 0o644);
  await installer.install("1", path, "linux", signal, () => {}, "verify");
  expect((await stat(join(path, "bin/game"))).mode & 0o111).toBe(0o111);
});

test("update of the Steam app's own copy rewrites its folder and manifest and takes no MyGS ownership", async () => {
  const root = await fixture();
  const store = await StateStore.open(join(root, "private"));
  const apps = join(root, "library", "steamapps");
  const path = join(apps, "common", "Fixture");
  const acf = join(apps, "appmanifest_1.acf");
  await mkdir(join(path, "bin"), { recursive: true });
  await writeFile(join(path, "bin/game"), "old!!");
  await writeFile(join(path, "data"), "same");
  await writeFile(join(path, "save"), "mine");
  await writeFile(
    acf,
    '"AppState"\n{\n\t"appid"\t\t"1"\n\t"StateFlags"\t\t"6"\n\t"installdir"\t\t"Fixture"\n\t"buildid"\t\t"41"\n\t"InstalledDepots"\n\t{\n\t\t"10"\n\t\t{\n\t\t\t"manifest"\t\t"9"\n\t\t}\n\t}\n}\n',
  );
  const file = (filename: string, data: string) => ({
    filename,
    size: String(data.length),
    flags: 32,
    sha_content: hash(data),
    chunks: [{ sha: hash(data), offset: "0", cb_original: data.length }],
  });
  const chunks: Record<string, string> = {
    [hash("hello")]: "hello",
    [hash("same")]: "same",
  };
  let downloads = 0;
  const source: any = {
    appInfo: async () => info,
    manifest: async () => ({
      files: [file("bin/game", "hello"), file("data", "same")],
    }),
    chunk: async (_a: string, _d: string, sha: string) => {
      downloads++;
      return Buffer.from(chunks[sha]!);
    },
    owned: async () => ["1"],
    steamId: () => "7656",
  };
  let steamRunning = true;
  const installer = new Installer(store, source, async () => steamRunning);
  const signal = new AbortController().signal;
  const update = () =>
    installer.install("1", path, "linux", signal, () => {}, "update");
  await expect(update()).rejects.toThrow("Close Steam");
  steamRunning = false;
  const game = await update();
  expect(game.managed).toBe(false);
  // Only the changed file is downloaded; the game's own files stay.
  expect(downloads).toBe(1);
  expect(await readFile(join(path, "bin/game"), "utf8")).toBe("hello");
  expect(await readFile(join(path, "save"), "utf8")).toBe("mine");
  const published = await readFile(acf, "utf8");
  expect(published).toContain('"StateFlags"\t\t"4"');
  expect(published).toContain('"buildid"\t\t"42"');
  expect((await store.installs())["1"]).toBeUndefined();
  expect(await exists(join(path, ".mygs-publish.json"))).toBe(false);
  // A plain install never takes a Steam app folder.
  await expect(
    installer.install("1", path, "linux", signal, () => {}),
  ).rejects.toThrow("not managed by MyGS");
});

test("update of the Steam app's own copy covers its installed DLC depots and publishes the manifest last", async () => {
  const root = await fixture();
  const store = await StateStore.open(join(root, "private"));
  const apps = join(root, "library", "steamapps");
  const path = join(apps, "common", "Fixture");
  const acf = join(apps, "appmanifest_1.acf");
  await mkdir(path, { recursive: true });
  const pending =
    '"AppState"\n{\n\t"appid"\t\t"1"\n\t"StateFlags"\t\t"6"\n\t"installdir"\t\t"Fixture"\n\t"buildid"\t\t"41"\n\t"InstalledDepots"\n\t{\n\t\t"10"\n\t\t{\n\t\t\t"manifest"\t\t"9"\n\t\t}\n\t\t"12"\n\t\t{\n\t\t\t"manifest"\t\t"8"\n\t\t\t"dlcappid"\t\t"5"\n\t\t}\n\t}\n}\n';
  await writeFile(acf, pending);
  const withDlc = {
    ...info,
    depots: {
      ...info.depots,
      "12": {
        config: { oslist: "linux" },
        dlcappid: "5",
        manifests: { public: { gid: "102", size: "3" } },
      },
    },
  };
  const file = (filename: string, data: string) => ({
    filename,
    size: String(data.length),
    flags: 0,
    sha_content: hash(data),
    chunks: [{ sha: hash(data), offset: "0", cb_original: data.length }],
  });
  const data: Record<string, string> = { "10": "game", "12": "dlc" };
  let owned = ["1"];
  let failChunks = false;
  const source: any = {
    appInfo: async () => withDlc,
    manifest: async (_a: string, depot: string) => ({
      files: [file(`depot${depot}`, data[depot]!)],
    }),
    chunk: async (_a: string, _d: string, sha: string) => {
      if (failChunks) throw new Error("connection lost");
      return Buffer.from(Object.values(data).find((d) => hash(d) === sha)!);
    },
    owned: async () => owned,
    steamId: () => "7656",
  };
  const installer = new Installer(store, source, async () => false);
  const signal = new AbortController().signal;
  const update = () =>
    installer.install("1", path, "linux", signal, () => {}, "update");
  // An installed DLC depot MyGS cannot plan is left to Steam; nothing changes.
  await expect(update()).rejects.toThrow("Steam updates this game");
  expect(await readFile(acf, "utf8")).toBe(pending);
  // Interrupted before every file is in place: the manifest keeps its update flags.
  owned = ["1", "5"];
  failChunks = true;
  await expect(update()).rejects.toThrow();
  expect(await readFile(acf, "utf8")).toBe(pending);
  expect(await exists(join(path, "depot10"))).toBe(false);
  // The next update finishes it, the DLC depot included.
  failChunks = false;
  const game = await update();
  expect(game.managed).toBe(false);
  expect(await readFile(join(path, "depot10"), "utf8")).toBe("game");
  expect(await readFile(join(path, "depot12"), "utf8")).toBe("dlc");
  const published = await readFile(acf, "utf8");
  expect(published).toContain('"StateFlags"\t\t"4"');
  expect(published).toContain('"12"');
});

test("update of the Steam app's own copy keeps every key of Steam's manifest it does not change", async () => {
  const root = await fixture();
  const store = await StateStore.open(join(root, "private"));
  const apps = join(root, "library", "steamapps");
  const path = join(apps, "common", "Fixture");
  const acf = join(apps, "appmanifest_1.acf");
  await mkdir(path, { recursive: true });
  // As Steam writes it, with an update downloaded but not applied.
  const steam = `"AppState"
{
	"appid"		"1"
	"universe"		"1"
	"LauncherPath"		"C:\\\\Program Files (x86)\\\\Steam\\\\steam.exe"
	"name"		"Fixture"
	"StateFlags"		"1030"
	"installdir"		"Fixture"
	"LastUpdated"		"1700000000"
	"LastPlayed"		"1700000500"
	"SizeOnDisk"		"3"
	"StagingSize"		"0"
	"buildid"		"41"
	"LastOwner"		"76561190000000000"
	"UpdateResult"		"0"
	"BytesToDownload"		"4096"
	"BytesDownloaded"		"1024"
	"BytesToStage"		"8192"
	"BytesStaged"		"0"
	"TargetBuildID"		"42"
	"AutoUpdateBehavior"		"0"
	"AllowOtherDownloadsWhileRunning"		"0"
	"ScheduledAutoUpdate"		"1700001000"
	"FutureKey"		"kept"
	"InstalledDepots"
	{
		"10"
		{
			"manifest"		"9"
			"size"		"3"
		}
	}
	"SharedDepots"
	{
		"228988"		"228980"
	}
	"InstallScripts"
	{
		"10"		"installscript.vdf"
	}
	"UserConfig"
	{
		"language"		"german"
		"DisabledDLC"		""
	}
	"MountedConfig"
	{
		"language"		"german"
		"FutureNested"		"kept too"
	}
}
`;
  await writeFile(acf, steam);
  const file = (filename: string, data: string) => ({
    filename,
    size: String(data.length),
    flags: 0,
    sha_content: hash(data),
    chunks: [{ sha: hash(data), offset: "0", cb_original: data.length }],
  });
  const source: any = {
    appInfo: async () => ({
      ...info,
      depots: {
        ...info.depots,
        "10": { ...info.depots["10"], config: { oslist: "linux", osarch: "64" } },
      },
    }),
    manifest: async () => ({ files: [file("game", "new")] }),
    chunk: async () => Buffer.from("new"),
    owned: async () => ["1"],
    steamId: () => "7656",
  };
  const installer = new Installer(store, source, async () => false);
  const signal = new AbortController().signal;
  await installer.install("1", path, "linux", signal, () => {}, "update");
  const published = parseAcf(await readFile(acf, "utf8"))!;
  const before = parseAcf(steam)!;
  // The update's own keys change.
  expect(published.StateFlags).toBe("4");
  expect(published.buildid).toBe("42");
  expect(published.TargetBuildID).toBe("42");
  expect(published.InstalledDepots["10"].manifest).toBe("100");
  for (const key of ["BytesToDownload", "BytesDownloaded", "BytesToStage", "BytesStaged", "ScheduledAutoUpdate"])
    expect(published[key]).toBe("0");
  expect(published.LastUpdated).toMatch(/^\d+$/);
  // Every other key, known or not, stays as Steam wrote it.
  const changed = new Set(["StateFlags", "buildid", "TargetBuildID", "InstalledDepots", "SizeOnDisk", "LastUpdated",
    "BytesToDownload", "BytesDownloaded", "BytesToStage", "BytesStaged", "ScheduledAutoUpdate", "UpdateResult"]);
  for (const key of Object.keys(before))
    if (!changed.has(key)) expect([key, published[key]]).toEqual([key, before[key]]);
  expect(Object.keys(published)).toEqual(Object.keys(before));
  expect(published.UserConfig.language).toBe("german");
  expect(published.MountedConfig.FutureNested).toBe("kept too");
  // A beta branch is left to Steam: MyGS fetches the public build.
  await writeFile(acf, steam.replace('"DisabledDLC"\t\t""', '"BetaKey"\t\t"beta"'));
  await expect(
    installer.install("1", path, "linux", signal, () => {}, "update"),
  ).rejects.toThrow("Steam updates this game");
});
test("a later depot's file overrides an earlier one, as Steam mounts depots", async () => {
  const root = await fixture();
  const store = await StateStore.open(join(root, "private"));
  const path = join(root, "library", "steamapps", "common", "Fixture");
  // A base depot and its English language depot both list `data/text.cfg` (EA games do).
  const overlapping = {
    ...info,
    depots: {
      "20": { manifests: { public: { gid: "200", size: "10" } } },
      "21": {
        config: { language: "english" },
        manifests: { public: { gid: "210", size: "5" } },
      },
      branches: { public: { buildid: "42" } },
    },
  };
  const file = (filename: string, body: string) => ({
    filename,
    size: String(body.length),
    flags: 0,
    sha_content: hash(body),
    chunks: [{ sha: hash(body), offset: "0", cb_original: body.length }],
  });
  const source: any = {
    appInfo: async () => overlapping,
    manifest: async (_app: string, depot: string) => ({
      files:
        depot === "20"
          ? [file("bin/game", "game!"), file("data/text.cfg", "base")]
          : [file("data/text.cfg", "english")],
    }),
    chunk: async (_app: string, _depot: string, sha: string) =>
      Buffer.from(
        [ "game!", "base", "english" ].find((b) => hash(b) === sha) ?? "",
      ),
    owned: async () => ["1"],
    steamId: () => "7656",
  };
  const installer = new Installer(store, source, async () => false);
  await installer.install(
    "1",
    path,
    "windows",
    new AbortController().signal,
    () => {},
  );
  expect(await readFile(join(path, "data/text.cfg"), "utf8")).toBe("english");
  expect(await readFile(join(path, "bin/game"), "utf8")).toBe("game!");
});
