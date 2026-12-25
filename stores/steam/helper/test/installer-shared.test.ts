// SPDX-License-Identifier: MIT
import { afterEach, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Installer, type ContentSource } from "../src/installer";
import { Mover } from "../src/mover";
import { toGame, type AppInfo } from "../src/metadata";
import { SteamNetwork } from "../src/network";
import { exists, SafeError } from "../src/storage";
import { StateStore } from "./state-fixture";

const roots: string[] = [];
afterEach(async () => {
  await Promise.all(
    roots.splice(0).map((root) => rm(root, { recursive: true, force: true })),
  );
});

async function fixture() {
  const root = await mkdtemp(join(tmpdir(), "mygs-steam-shared-"));
  roots.push(root);
  const store = await StateStore.open(join(root, "state"));
  const path = join(root, "library");
  const sharedDir = join(path, "steamapps", "common", "Shared Tool");
  const sharedInfo: AppInfo = {
    common: { name: "Shared Tool", type: "Game" },
    config: { installdir: "Shared Tool" },
    depots: {
      "30": {
        sharedinstall: "1",
        depotfromapp: "4",
        config: { oslist: "windows", language: "english" },
      },
      "31": {
        config: { oslist: "linux" },
        manifests: { public: { gid: "311" } },
      },
      "32": { manifests: { public: { gid: "321" } } },
      "33": { manifests: { public: { gid: "331" } } },
      "34": { manifests: { public: { gid: "341" } } },
      "35": { manifests: { public: { gid: "351" } } },
    },
  };
  const publicManifest = { gid: "301", size: "7" };
  const installGame = async (
    id: string,
    needsShared = true,
    extra: AppInfo = {},
    library = path,
    platform: "windows" | "linux" = "windows",
  ) => {
    const installDir = join(library, "steamapps", "common", id);
    await mkdir(installDir, { recursive: true });
    const acf = `"AppState" { "appid" "${id}" "installdir" "${id}" }`;
    await writeFile(join(library, "steamapps", `appmanifest_${id}.acf`), acf);
    await store.saveInstall({
      manifestHash: createHash("sha1").update(acf).digest("hex"),
      appId: id,
      installDir,
      platform,
      language: "german",
      version: "1",
      depots: [],
      files: [],
      launchInfo: {
        depots: needsShared
          ? { "30": { sharedinstall: "1", depotfromapp: "3" }, ...extra }
          : {},
      },
    });
  };
  const contents = Buffer.from("install");
  const sha1 = createHash("sha1").update(contents).digest("hex");
  const keys: string[] = [],
    manifests: string[] = [],
    chunks: string[] = [];
  const source: ContentSource = {
    owned: async () => ["1", "2"],
    steamId: () => "7656",
    appInfo: async (app) =>
      app === "4"
        ? { depots: { "30": { manifests: { public: publicManifest } } } }
        : sharedInfo,
    depotKey: async (app) => {
      keys.push(app);
      if (app === "3")
        throw new SafeError("Steam access was denied", "authentication_failed");
    },
    manifest: async (app, depot) => {
      manifests.push(app + ":" + depot);
      return {
        files: [
          {
            filename: depot === "30" ? "setup\\install.vdf" : `file-${depot}`,
            size: contents.length,
            flags: depot === "30" ? 256 : 0,
            sha_content: sha1,
            chunks: [{ sha: sha1, offset: 0, cb_original: contents.length }],
          },
        ],
      };
    },
    chunk: async (app) => {
      chunks.push(app);
      return contents;
    },
  };
  const installer = new Installer(store, source, async () => false);
  const sharedRecord = async (library = path) =>
    Object.values(await store.installs()).find((record) =>
      record.shared && record.installDir === join(library, "steamapps", "common", "Shared Tool"),
    );
  const signal = new AbortController().signal;
  const install = (game: string, from = path, cancel = signal) =>
    installer.installShared("3", game, from, cancel, () => {});
  return {
    store,
    path,
    sharedDir,
    sharedInfo,
    sharedRecord,
    publicManifest,
    installGame,
    installer,
    install,
    source,
    keys,
    manifests,
    chunks,
  };
}

test("only_the_depots_the_game_references_are_installed", async () => {
  const f = await fixture();
  await f.installGame("1", true, {
    "32": { sharedinstall: "1", depotfromapp: "3", config: { oslist: "linux" } },
    "33": { sharedinstall: "1", depotfromapp: "3", config: { osarch: "32" } },
    "34": { sharedinstall: "1", depotfromapp: "3", config: { language: "english" } },
  });
  await f.install("1");
  expect(f.manifests).toEqual(["1:30"]);
  f.sharedInfo.depots["35"].manifests.public.gid = "352";
  expect(await f.installer.sharedStatus("3", "1")).toMatchObject({ current: true });
});

test("offline_shared_status_answers_from_the_installed_app_info", async () => {
  const f = await fixture();
  await f.installGame("1");
  await f.install("1");
  f.source.connected = () => false;
  f.source.appInfo = () => new Promise(() => {});
  const status = await Promise.race([
    f.installer.sharedStatus("3", "1"),
    Bun.sleep(1000).then(() => "waited"),
  ]);
  expect(status).toMatchObject({ installed: true, current: true });
});

test("offline_shared_status_reports_a_depot_another_game_needs_as_missing", async () => {
  const f = await fixture();
  await f.installGame("1");
  await f.installGame("2", true, {
    "33": { sharedinstall: "1", depotfromapp: "3" },
  });
  await f.install("1");
  f.source.connected = () => false;
  f.source.appInfo = () => new Promise(() => {});
  expect(await f.installer.sharedStatus("3", "1")).toMatchObject({ current: true });
  expect(await f.installer.sharedStatus("3", "2")).toMatchObject({
    installed: true,
    current: false,
  });
});

test("two_games_install_the_union_of_their_shared_depots", async () => {
  const f = await fixture();
  await f.installGame("1", true, {
    "32": { sharedinstall: "1", depotfromapp: "3", config: { language: "german" } },
  });
  await f.installGame("2", true, {
    "33": { sharedinstall: "1", depotfromapp: "3" },
  });
  await f.install("1");
  await f.install("2");
  expect((await f.sharedRecord())!.depots.map((d) => d.depotId)).toEqual([
    "30", "32", "33",
  ]);
  expect(f.manifests).toEqual(["1:30", "1:32", "1:30", "1:32", "2:33"]);
  expect(await f.installer.sharedStatus("3", "1")).toMatchObject({ current: true });
  f.sharedInfo.depots["32"].manifests.public.gid = "322";
  expect(await f.installer.sharedStatus("3", "1")).toMatchObject({ current: false });
  await f.installer.uninstall("1");
  await f.install("2");
  expect((await f.sharedRecord())!.depots.map((d) => d.depotId)).toEqual([
    "30", "33",
  ]);
  await f.installer.uninstall("2");
  expect(await exists(f.sharedDir)).toBe(false);
});

test("installs_a_shared_app_for_an_installed_game", async () => {
  const f = await fixture();
  await f.installGame("1");
  const result = {
    app: "3",
    install_dir: f.sharedDir,
    install_scripts: ["setup/install.vdf"],
  };
  expect(await f.install("1")).toEqual(result);
  expect(
    await readFile(join(f.sharedDir, "setup", "install.vdf"), "utf8"),
  ).toBe("install");
  expect(f.keys).toEqual(["3", "1"]);
  expect(f.manifests).toEqual(["1:30"]);
  expect(f.chunks).toEqual(["1"]);
  const manifest = join(f.path, "steamapps", "appmanifest_3.acf");
  const acf = await readFile(manifest, "utf8");
  expect(acf).toMatch(/"appid"\s+"3"/);
  expect(acf).toMatch(/"installdir"\s+"Shared Tool"/);
  expect(acf).toMatch(/"MyGSSharedApp"\s+"1"/);
  expect(acf).toMatch(/"StateFlags"\s+"4"/);
  expect(acf).toMatch(/"manifest"\s+"301"/);
  expect(await f.installer.sharedStatus("3", "1")).toEqual({
    installed: true,
    current: true,
    install_dir: result.install_dir,
    install_scripts: result.install_scripts,
    depot_manifests: { "30": "301" },
  });
  f.publicManifest.gid = "302";
  expect(await f.installer.sharedStatus("3", "1")).toMatchObject({
    installed: true,
    current: false,
  });
  await f.install("1");
  expect(await readFile(manifest, "utf8")).toMatch(/"manifest"\s+"302"/);
  expect(await f.installer.sharedStatus("3", "1")).toMatchObject({
    installed: true,
    current: true,
    depot_manifests: { "30": "302" },
  });
});

test("refuses_a_shared_app_no_installed_game_needs", async () => {
  const f = await fixture();
  await expect(f.install("1")).rejects.toBeInstanceOf(SafeError);
  await f.installGame("1", false);
  await expect(f.install("1")).rejects.toBeInstanceOf(SafeError);
  await f.installGame("1");
  await expect(
    f.install("1", join(f.path, "elsewhere")),
  ).rejects.toBeInstanceOf(SafeError);
  expect(f.manifests).toEqual([]);
  expect(await exists(f.sharedDir)).toBe(false);
});

test("two_games_share_one_copy_and_the_last_uninstall_removes_it", async () => {
  const f = await fixture();
  await f.installGame("1");
  await f.installGame("2");
  await f.install("1");
  await f.install("2");
  expect(f.chunks).toEqual(["1"]);
  expect((await f.sharedRecord())!.usedBy).toEqual(["1", "2"]);
  const manifest = join(f.path, "steamapps", "appmanifest_3.acf");
  await f.installer.uninstall("1");
  expect((await f.sharedRecord())!.usedBy).toEqual(["2"]);
  expect(await exists(f.sharedDir)).toBe(true);
  expect(await exists(manifest)).toBe(true);
  await f.installer.uninstall("2");
  expect(await f.sharedRecord()).toBeUndefined();
  expect(await exists(manifest)).toBe(false);
  expect(await exists(f.sharedDir)).toBe(false);
});

test("uninstall_removes_the_last_referenced_copy_even_without_used_by", async () => {
  const f = await fixture();
  await f.installGame("1");
  await f.installGame("2");
  await f.install("1");
  const copy = (await f.sharedRecord())!;
  await f.store.saveInstall({ ...copy, usedBy: [] });

  await f.installer.uninstall("1");
  expect(await exists(f.sharedDir)).toBe(true);
  // Game 2 reused the files at launch without registering itself via install_shared.
  await f.store.saveInstall({ ...copy, usedBy: [] });
  await f.installer.uninstall("2");
  expect(await f.sharedRecord()).toBeUndefined();
  expect(await exists(f.sharedDir)).toBe(false);
});

test("a_cancelled_shared_install_leaves_no_ready_record", async () => {
  const f = await fixture();
  await f.installGame("1");
  const cancel = new AbortController();
  f.source.chunk = async () => {
    cancel.abort();
    return Buffer.from("install");
  };
  await expect(f.install("1", f.path, cancel.signal)).rejects.toThrow(
    "cancelled",
  );
  expect(await f.installer.sharedStatus("3", "1")).toEqual({
    installed: false,
    current: false,
  });
  expect(await exists(join(f.sharedDir, ".mygs-partial"))).toBe(false);
  await f.installer.uninstall("1");
  expect(await f.sharedRecord()).toBeUndefined();
  expect(await exists(f.sharedDir)).toBe(false);
});

test("shared_records_are_not_library_games", async () => {
  const f = await fixture();
  await f.installGame("1");
  await f.install("1");
  expect(
    toGame("3", f.sharedInfo, await f.sharedRecord()),
  ).toBeUndefined();
  const network = new SteamNetwork(f.store);
  network.owned = async () => ["1", "3"];
  network.appInfo = async (app) =>
    app === "3" ? f.sharedInfo : { common: { type: "Game" } };
  const library = await network.sync(new AbortController().signal, () => {});
  expect(library.games.map((game) => game.app_id)).toEqual(["1"]);
});

test("an_inaccessible_shared_depot_leaves_no_ready_record", async () => {
  const f = await fixture();
  await f.installGame("1");
  f.source.manifest = async () => {
    throw new SafeError("No manifest");
  };
  await expect(f.install("1")).rejects.toBeInstanceOf(SafeError);
  expect(await f.installer.sharedStatus("3", "1")).toEqual({
    installed: false,
    current: false,
  });
  expect(await exists(join(f.sharedDir, ".mygs-partial"))).toBe(false);
});

test("a_missing_shared_directory_is_downloaded_again", async () => {
  const f = await fixture();
  await f.installGame("1");
  await f.install("1");
  await rm(f.sharedDir, { recursive: true });
  expect(await f.installer.sharedStatus("3", "1")).toEqual({
    installed: false,
    current: false,
  });
  await f.install("1");
  expect(await readFile(join(f.sharedDir, "setup", "install.vdf"), "utf8")).toBe(
    "install",
  );
});

test("a second game checks its own shared depots before reusing a copy", async () => {
  const f = await fixture();
  await f.installGame("1");
  await f.installGame("2", true, {
    "33": { sharedinstall: "1", depotfromapp: "3" },
  });
  await f.install("1");
  expect(await f.installer.sharedStatus("3", "2")).toMatchObject({ current: false });
  await f.install("2");
  expect(await f.installer.sharedStatus("3", "2")).toMatchObject({ current: true });
  expect(await exists(join(f.sharedDir, "file-33"))).toBe(true);
});

test("shared copies belong to their libraries and a game can move between them", async () => {
  const f = await fixture();
  const other = f.path + "-other";
  const shared = join(other, "steamapps", "common", "Shared Tool");
  await f.installGame("1");
  await f.installGame(
    "2", true, { "33": { sharedinstall: "1", depotfromapp: "3" } }, other,
  );
  await f.install("1");
  await f.install("2", other);
  expect(await exists(join(f.sharedDir, "file-33"))).toBe(false);
  expect(await exists(join(shared, "file-33"))).toBe(true);
  expect(await f.installer.sharedStatus("3", "2")).toMatchObject({
    current: true,
    install_dir: shared,
  });
  const signal = new AbortController().signal;
  await new Mover(f.store, async () => false).move(
    "1", join(other, "steamapps", "common", "1"), signal, () => {},
  );
  expect(await f.installer.sharedStatus("3", "1")).toMatchObject({
    current: true,
    install_dir: shared,
  });
  await f.install("1", other);
  await f.installer.uninstall("1");
  expect(await exists(f.sharedDir)).toBe(false);
  expect(await exists(shared)).toBe(true);
  await f.installer.uninstall("2");
  expect(await exists(shared)).toBe(false);
});

test("a deleted shared script or installer is restored even if the folder remains", async () => {
  const f = await fixture();
  await f.installGame("1", true, {
    "33": { sharedinstall: "1", depotfromapp: "3" },
  });
  await f.install("1");
  for (const name of ["setup/install.vdf", "file-33"]) {
    const file = join(f.sharedDir, name);
    await rm(file);
    expect(await f.installer.sharedStatus("3", "1")).toMatchObject({
      installed: true,
      current: false,
    });
    await f.install("1");
    expect(await readFile(file, "utf8")).toBe("install");
  }
});

test("a Linux game neither reports nor downloads shared apps", async () => {
  const f = await fixture();
  await f.installGame("2");
  await f.install("2");
  f.manifests.length = 0;
  await f.installGame("1", true, {}, f.path, "linux");
  const game = (await f.store.installs())["1"];
  expect(toGame("1", game.launchInfo!, game).required_prerequisites).not.toContain("steam_shared_app:3");
  await expect(f.install("1")).rejects.toBeInstanceOf(SafeError);
  expect(await f.installer.sharedStatus("3", "1")).toEqual({
    installed: false,
    current: false,
  });
  expect(f.manifests).toEqual([]);
});

test("backfills the manifest for an existing shared copy", async () => {
  const f = await fixture();
  await f.installGame("1");
  await f.install("1");
  const manifest = join(f.path, "steamapps", "appmanifest_3.acf");
  await rm(manifest, { force: true });
  const record = (await f.sharedRecord())!;
  await f.store.saveInstall({ ...record, manifestHash: undefined });

  expect(await f.installer.sharedStatus("3", "1")).toMatchObject({
    installed: true,
    current: false,
  });
  await f.install("1");
  expect(await readFile(manifest, "utf8")).toMatch(/"MyGSSharedApp"\s+"1"/);
  expect(await f.installer.sharedStatus("3", "1")).toMatchObject({ current: true });
  expect(f.chunks).toEqual(["1"]);
});

for (const action of ["retry", "uninstall"] as const) {
  test(`can ${action} after interruption between publishing a shared manifest and saving its record`, async () => {
    const f = await fixture();
    await f.installGame("1");
    const saveInstall = f.store.saveInstall.bind(f.store);
    f.store.saveInstall = async (record) => {
      if (record.shared && !record.pending)
        throw Error("interrupted registration");
      return saveInstall(record);
    };
    await expect(f.install("1")).rejects.toThrow("interrupted registration");
    const manifest = join(f.path, "steamapps", "appmanifest_3.acf");
    expect(await exists(manifest)).toBe(true);
    f.store.saveInstall = saveInstall;

    if (action === "retry") {
      await f.install("1");
      expect(await f.installer.sharedStatus("3", "1")).toMatchObject({ current: true });
    }
    await f.installer.uninstall("1");
    expect(await exists(manifest)).toBe(false);
    expect(await f.sharedRecord()).toBeUndefined();
  });
}
