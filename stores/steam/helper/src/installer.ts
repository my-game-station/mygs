// SPDX-License-Identifier: MIT
import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import {
  chmod,
  lstat,
  link,
  mkdir,
  open,
  readFile,
  readdir,
  readlink,
  rename,
  rmdir,
  rm,
  stat,
  statfs,
  unlink,
} from "node:fs/promises";
import { basename, dirname, isAbsolute, join, resolve } from "node:path";
import {
  appId,
  nativeLaunchExecutables,
  preferredArch,
  resolveDepots,
  chooseDepotLanguage,
  sharedDepotReferences,
  steamManifest,
  updatedSteamManifest,
  toGame,
  type AppInfo,
} from "./metadata";
import {
  atomicFile,
  atomicJson,
  exists,
  libraryRoot,
  noSymlinks,
  safePath,
  SafeError,
  sharedInstallKey,
  StateStore,
  type Depot,
  type Install,
  type Platform,
} from "./storage";
import type { ReportProgress } from "./protocol";
import { bounded, requestError } from "./request-budget";
import { parseAcf } from "./registration";
export interface ContentSource {
  owned(signal?: AbortSignal): Promise<string[]>;
  ownedDepots?(signal?: AbortSignal): Promise<string[]>;
  appInfo(id: string, signal?: AbortSignal): Promise<AppInfo>;
  depotKey?(app: string, depot: string, signal?: AbortSignal): Promise<void>;
  manifest(
    app: string,
    depot: string,
    manifest: string,
    signal?: AbortSignal,
  ): Promise<any>;
  chunk(
    app: string,
    depot: string,
    sha: string,
    signal?: AbortSignal,
    server?: unknown,
  ): Promise<Buffer>;
  steamId(): string;
  /** False while no Steam session is connected; a request would wait for a reconnect. */
  connected?(): boolean;
  /** Content servers for an app; each one may be passed back to chunk(). */
  servers?(app: string, signal?: AbortSignal): Promise<unknown[]>;
  markPublishing?(id: string): Promise<void>;
  clearPublishing?(id: string): Promise<void>;
}
function coversDepots(installed: Depot[], available: Depot[]) {
  return available.every((depot) =>
    installed.some(
      (old) =>
        old.depotId === depot.depotId && old.manifestId === depot.manifestId,
    ),
  );
}
function sharedGame(record?: Install): record is Install {
  return (
    !!record &&
    !record.shared &&
    !record.pending &&
    !record.uninstalling &&
    record.platform === "windows"
  );
}
async function sharedFileExists(record: Install, path: string) {
  try {
    return (await lstat(await safePath(record.installDir, path))).isFile();
  } catch (error: any) {
    if (error.code === "ENOENT" || error.code === "ENOTDIR") return false;
    throw error;
  }
}
async function sharedFilesPresent(record: Install) {
  const paths = new Set([
    ...record.files.map((file) => file.path),
    ...(record.requiredPrerequisites || []),
  ]);
  for (const path of paths)
    if (!(await sharedFileExists(record, path))) return false;
  return true;
}
function needsShared(game: Install, app: string, info: AppInfo) {
  return toGame(game.appId, info, game)?.required_prerequisites.includes(
    `steam_shared_app:${app}`,
  );
}
export const CHUNK_CONCURRENCY = 16;
const CHUNK_REQUEST_CAP = 64;
const FULL_CHUNK_BYTES = 1024 * 1024;
const FILE_FINISH_CONCURRENCY = 16;
const CHUNK_ATTEMPTS = 5;
const SERVER_COOLDOWN_MS = 60_000;
const TUNING = {
  concurrency: CHUNK_CONCURRENCY,
  checkpointBytes: 256 * 1024 * 1024,
  chunkTimeoutMs: 30_000,
  progressMs: 250,
};
// Per-job round robin over content servers; a failed server rests for 60 s.
export class ContentServers {
  private cursor = 0;
  private failed = new Map<unknown, number>();
  constructor(
    private list: unknown[],
    private now = Date.now,
  ) {}
  next(tried: Set<unknown> = new Set()) {
    const n = this.list.length;
    if (!n) return undefined;
    const now = this.now();
    const resting = (s: unknown) => (this.failed.get(s) ?? 0) > now;
    for (const relaxed of [false, true])
      for (let i = 0; i < n; i++) {
        const index = (this.cursor + i) % n,
          server = this.list[index];
        if (!tried.has(server) && (relaxed || !resting(server))) {
          this.cursor = (index + 1) % n;
          return server;
        }
      }
    const server = this.list[this.cursor];
    this.cursor = (this.cursor + 1) % n;
    return server;
  }
  fail(server: unknown) {
    this.failed.set(server, this.now() + SERVER_COOLDOWN_MS);
  }
}
const sha1 = (data: Buffer | string) =>
  createHash("sha1").update(data).digest("hex");
// Steam manifests give an empty file a sha_content of 40 zeros, not the SHA-1 of no bytes, so
// an empty file hashes to that to compare equal with every manifest and recorded checksum.
export const EMPTY_FILE_SHA = "0".repeat(40);
const HASH_READ_BYTES = 1 << 20;
const UNINSTALL_CONCURRENCY = 4;
export async function fileHash(path: string, signal?: AbortSignal) {
  const hash = createHash("sha1");
  let size = 0;
  // Checked per read so a pause during a large file answers the host's cancel in time.
  // Large reads: each read waits behind a running download's work on the helper's one
  // thread, so 64 KiB reads made an uninstall or check during a download minutes long.
  for await (const data of createReadStream(path, { highWaterMark: HASH_READ_BYTES })) {
    if (signal) cancelled(signal);
    size += data.length;
    hash.update(data);
  }
  return size ? hash.digest("hex") : EMPTY_FILE_SHA;
}
async function removeEmptyFolders(path: string) {
  const entries = await readdir(path, { withFileTypes: true }).catch(() => []);
  for (const entry of entries) {
    if (entry.isDirectory()) await removeEmptyFolders(join(path, entry.name));
  }
  await rmdir(path).catch(() => {});
}
function cancelled(signal: AbortSignal) {
  if (signal.aborted) throw new SafeError("Operation cancelled");
}
function integer(value: unknown) {
  const n = Number(value);
  if (!Number.isSafeInteger(n) || n < 0)
    throw new SafeError("Invalid Steam manifest size or offset");
  return n;
}
function downloadBudget(limit: number) {
  let used = 0;
  let available: Promise<void> | undefined;
  let wake: (() => void) | undefined;
  return async (weight: number) => {
    while (used + weight > limit) {
      available ??= new Promise<void>((resolve) => {
        wake = resolve;
      });
      await available;
    }
    used += weight;
    return () => {
      used -= weight;
      wake?.();
      available = undefined;
      wake = undefined;
    };
  };
}
export async function steamRunning(
  root = "/proc",
  uid = process.getuid?.() ?? -1,
) {
  // Only this user's official client counts, matched by executable like the host's
  // client::running. Proton games run under a Wine "steam.exe", which is not Steam.
  try {
    for (const item of await readdir(root)) {
      if (!/^\d+$/.test(item)) continue;
      try {
        if ((await stat(join(root, item))).uid !== uid) continue;
        const exe = basename(await readlink(join(root, item, "exe")));
        if (["steam", "steamwebhelper", "steamservice"].includes(exe))
          return true;
      } catch {}
    }
  } catch {
    throw new SafeError("Cannot confirm Steam is idle on this host");
  }
  return false;
}
export class Installer {
  constructor(
    private store: StateStore,
    private source: ContentSource,
    private isSteamRunning = steamRunning,
    private tuning: Partial<typeof TUNING> = {},
  ) {}
  // Bad data, timeouts, connection errors and 5xx retry on another server.
  // Rate limits, cancellation and account errors propagate at once.
  private async fetchChunk(
    depot: Depot,
    sha: string,
    length: number,
    signal: AbortSignal,
    servers: ContentServers,
    timeoutMs: number,
  ) {
    const tried = new Set<unknown>();
    let last: SafeError | undefined;
    for (let attempt = 0; attempt < CHUNK_ATTEMPTS; attempt++) {
      const server = servers.next(tried);
      tried.add(server);
      try {
        const data = await bounded(
          Promise.resolve().then(() =>
            this.source.chunk(depot.appId, depot.depotId, sha, signal, server),
          ),
          timeoutMs,
          signal,
        );
        if (data.length === length && sha1(data) === sha) return data;
        last = new SafeError(
          "Steam download chunk checksum failed",
          "integrity_failed",
        );
      } catch (error) {
        if (signal.aborted)
          throw new SafeError("Operation cancelled", "cancelled");
        last = requestError(error);
        if (
          !["request_failed", "request_timeout", "integrity_failed"].includes(
            last.code ?? "",
          )
        )
          throw last;
      }
      if (server !== undefined) servers.fail(server);
    }
    throw last!;
  }
  private destination(path: string) {
    if (
      typeof path !== "string" ||
      !isAbsolute(path) ||
      resolve(path) !== path ||
      basename(dirname(path)) !== "common" ||
      basename(dirname(dirname(path))) !== "steamapps" ||
      basename(path).startsWith(".")
    )
      throw new SafeError(
        "Choose an installation under a Steam library steamapps/common folder",
      );
    return path;
  }
  private manifestPath(path: string, id: string) {
    return join(dirname(dirname(path)), `appmanifest_${id}.acf`);
  }
  private async checkManifest(record: Install) {
    const path = this.manifestPath(record.installDir, record.appId);
    await noSymlinks(path);
    if (record.uninstalling && !(await exists(path))) return;
    if (record.manifestHash) {
      if (
        !(await exists(path)) ||
        sha1(await readFile(path)) !== record.manifestHash
      )
        throw new SafeError(
          "Steam changed this installation. Manage it in Steam",
        );
    } else if (await exists(path))
      throw new SafeError("Steam already registered this installation");
  }
  async install(
    id: string,
    path: string,
    platform: Platform,
    signal: AbortSignal,
    progress: ReportProgress,
    mode: "install" | "update" | "verify" | "repair" = "install",
    requestedLanguage = "english",
  ) {
    id = appId(id);
    const { info, installed } = await this.installContent(
      id,
      path,
      platform,
      signal,
      progress,
      mode,
      requestedLanguage,
    );
    const game = toGame(id, info, installed);
    // An update of the Steam app's own copy leaves it the Steam app's.
    return installed.steamApp ? { ...game, managed: false } : game;
  }
  async installShared(
    app: string,
    game: string,
    path: string,
    signal: AbortSignal,
    progress: ReportProgress,
  ) {
    app = appId(app);
    game = appId(game);
    if (app === game) throw new SafeError("A game cannot be its own shared app");
    const unlock = await this.store.lock(`app-${game}`);
    try {
      cancelled(signal);
      const record = (await this.store.installs())[game];
      if (!sharedGame(record))
        throw new SafeError(
          "Install the Windows game before downloading its shared app",
        );
      const gameDir = this.destination(record.installDir);
      if (path !== libraryRoot(gameDir))
        throw new SafeError("Use the installed game's Steam library");
      await noSymlinks(gameDir);
      if (!(await lstat(gameDir).catch(() => null))?.isDirectory())
        throw new SafeError("The installed game's folder is unavailable");
      const gameInfo =
        record.launchInfo || (await this.source.appInfo(game, signal));
      if (!needsShared(record, app, gameInfo))
        throw new SafeError("The installed game does not require this shared app");
      const info = await this.source.appInfo(app, signal);
      const folder = info.config?.installdir;
      if (typeof folder !== "string" || folder.includes("/") || !folder.trim())
        throw new SafeError(
          "The shared app's Steam installation folder is invalid",
        );
      const installDir = await safePath(
        join(path, "steamapps", "common"),
        folder,
      );
      const { installed } = await this.installContent(
        app,
        installDir,
        "windows",
        signal,
        progress,
        "install",
        record.language || "english",
        { game, info },
      );
      return {
        app,
        install_dir: installed.installDir,
        install_scripts: installed.requiredPrerequisites || [],
      };
    } finally {
      await unlock();
    }
  }
  private async sharedDepots(
    app: string,
    info: AppInfo,
    games: string[],
    library: string,
    records: Record<string, Install>,
    signal?: AbortSignal,
  ) {
    const resolved = new Map<string, { depot: Depot; game: string }>();
    for (const game of games) {
      const record = records[game];
      if (!sharedGame(record) || libraryRoot(record.installDir) !== library)
        continue;
      const gameInfo =
        record.launchInfo || (await this.source.appInfo(game, signal));
      const { platform } = record;
      const language = record.language || "english";
      const references = sharedDepotReferences(gameInfo, platform, language).filter(
        ([id, depot]) => String(depot.depotfromapp) === app && !resolved.has(id),
      );
      if (!references.length) continue;
      const depots = await resolveDepots(
        game,
        { depots: Object.fromEntries(references) },
        platform,
        preferredArch(gameInfo, platform),
        language,
        async (other) => other === app ? info : this.source.appInfo(other, signal),
        new Set(),
        new Set(),
        true,
      );
      for (const depot of depots) resolved.set(depot.depotId, { depot, game });
    }
    if (!resolved.size)
      throw new SafeError("No installed game references these shared depots");
    return resolved;
  }
  async sharedStatus(app: string, game: string, signal?: AbortSignal) {
    app = appId(app);
    game = appId(game);
    const records = await this.store.installs();
    const requiring = records[game];
    if (!sharedGame(requiring)) return { installed: false, current: false };
    const library = libraryRoot(requiring.installDir);
    const record = records[sharedInstallKey(app, library)];
    if (!record?.shared || record.pending || record.uninstalling)
      return { installed: false, current: false };
    await noSymlinks(record.installDir);
    if (!(await lstat(record.installDir).catch(() => null))?.isDirectory())
      return { installed: false, current: false };
    await this.checkManifest(record);
    let current = false;
    // Offline, Steam would only wait for a reconnect and then report the shared app
    // missing; the verified installed copy answers at once when it holds every depot
    // this game references, from the game's own saved app info.
    if (this.source.connected?.() === false) {
      const needed = requiring.launchInfo
        ? sharedDepotReferences(
            requiring.launchInfo,
            requiring.platform,
            requiring.language || "english",
          ).filter(
            ([, depot]) =>
              String(depot.depotfromapp) === app &&
              (!depot.dlcappid || String(depot.dlcappid) === game),
          )
        : undefined;
      const covered =
        !!needed &&
        needed.every(([id]) => record.depots.some((d) => d.depotId === id));
      if (!covered)
        process.stderr.write(
          `Steam shared app ${app} lacks a depot game ${game} needs; Steam is offline\n`,
        );
      current =
        covered &&
        !!record.manifestHash &&
        (await sharedFilesPresent(record));
    } else try {
      const info = await this.source.appInfo(app, signal);
      const resolved = await this.sharedDepots(
        app,
        info,
        [game],
        library,
        records,
        signal,
      );
      current =
        !!record.manifestHash &&
        coversDepots(record.depots, [...resolved.values()].map(({ depot }) => depot)) &&
        (await sharedFilesPresent(record));
    } catch (error) {
      if (!(error instanceof SafeError) || signal?.aborted) throw error;
    }
    return {
      installed: true,
      install_dir: record.installDir,
      install_scripts: record.requiredPrerequisites || [],
      depot_manifests: Object.fromEntries(
        record.depots.map(({ depotId, manifestId }) => [depotId, manifestId]),
      ),
      current,
    };
  }
  private async sharedManifest(
    app: string,
    game: string,
    depot: Depot,
    signal: AbortSignal,
  ) {
    const fetch = async (keyApp: string) => {
      await this.source.depotKey?.(keyApp, depot.depotId, signal);
      const manifest = await this.source.manifest(
        keyApp,
        depot.depotId,
        depot.manifestId,
        signal,
      );
      return { manifest, contentDepot: { ...depot, appId: keyApp } };
    };
    try {
      return await fetch(app);
    } catch (error) {
      cancelled(signal);
      if (requestError(error).code === "rate_limited") throw error;
      return fetch(game);
    }
  }
  private async installContent(
    id: string,
    path: string,
    platform: Platform,
    signal: AbortSignal,
    progress: ReportProgress,
    mode: "install" | "update" | "verify" | "repair",
    requestedLanguage: string,
    shared?: { game: string; info: AppInfo },
  ) {
    // Verify re-checks the recorded files; repair restores every file of the recorded
    // depots. Neither changes the build.
    const checking = mode === "verify" || mode === "repair";
    path = this.destination(path);
    if (!["linux", "windows"].includes(platform))
      throw new SafeError("Unsupported Steam platform");
    const unlock = await this.store.lock(`app-${id}`);
    const library = libraryRoot(path);
    const key = shared ? sharedInstallKey(id, library) : id;
    let sharedStage: string | undefined;
    try {
      cancelled(signal);
      await noSymlinks(path);
      if (!shared) {
        progress(0, "Checking game ownership");
        if (!(await this.source.owned(signal)).includes(id))
          throw new SafeError(
            "The connected Steam account does not own this game",
          );
      }
      const records = await this.store.installs();
      let record: Install | undefined = records[key];
      // The depots Steam installed in its own copy, DLC included, and its manifest.
      let steamAppDepots = new Set<string>();
      let steamAppState: Record<string, any> | undefined;
      if (record && !!record.shared !== !!shared)
        throw new SafeError("The Steam app has a different MyGS installation type");
      if (record && record.installDir !== path) {
        if (shared || !(await this.abandoned(record)))
          throw new SafeError(
            "This game is registered in another installation folder",
          );
        await this.store.deleteInstall(id);
        await rmdir(record.installDir).catch(() => {});
        record = undefined;
      }
      if (checking && !record)
        throw new SafeError("Install this game before verifying files");
      if (record?.uninstalling) record = await this.finishUninstall(record);
      if (record) {
        const journalPath = join(path, ".mygs-publish.json");
        await noSymlinks(journalPath);
        if (await exists(journalPath)) {
          const journal = JSON.parse(
            await readFile(journalPath, "utf8"),
          ) as Install & { manifestContent?: string };
          if (
            journal.appId !== id ||
            journal.installDir !== path ||
            !Array.isArray(journal.files)
          )
            throw new SafeError("Steam publication recovery state is invalid");
          record = { ...record, files: journal.files };
          const acfPath = this.manifestPath(path, id);
          await noSymlinks(acfPath);
          if (
            !record.manifestHash &&
            journal.manifestContent &&
            journal.manifestHash === sha1(journal.manifestContent) &&
            (await exists(acfPath))
          ) {
            await noSymlinks(acfPath);
            const current = await readFile(acfPath, "utf8");
            if (
              current !== journal.manifestContent &&
              journal.manifestContent.startsWith(current)
            ) {
              if (await this.isSteamRunning())
                throw new SafeError(
                  "Close Steam before recovering this MyGS installation",
                );
              await unlink(acfPath);
            }
          }
          if (
            journal.manifestHash &&
            (await exists(acfPath)) &&
            sha1(await readFile(acfPath)) === journal.manifestHash
          ) {
            record = {
              ...record,
              manifestHash: journal.manifestHash,
              version: journal.version || record.version,
              platform: journal.platform,
              depots: journal.depots || record.depots,
              language: journal.language,
              launchInfo: journal.launchInfo,
              requiredPrerequisites: journal.requiredPrerequisites || [],
            };
          }
        }
        await this.checkManifest(record);
        if (shared && !(await exists(path))) {
          record = { ...record, pending: true };
          await this.store.saveInstall(record);
          await mkdir(path);
        }
      } else if (mode === "update" && !shared) {
        // The Steam app's own copy with an update pending: MyGS updates it in its own
        // library folder and manifest, and records no MyGS ownership of it.
        const acfPath = this.manifestPath(path, id);
        await noSymlinks(acfPath);
        const content = (await exists(acfPath))
          ? await readFile(acfPath, "utf8")
          : "";
        const state = parseAcf(content);
        if (
          !state ||
          state.appid !== id ||
          state.installdir !== basename(path) ||
          !(Number(state.StateFlags) & 4) ||
          !(await lstat(path).catch(() => null))?.isDirectory()
        )
          throw new SafeError(
            "This folder or Steam installation is not managed by MyGS",
          );
        if (state.UserConfig?.platform_override_source === "windows")
          platform = "windows";
        if (typeof state.UserConfig?.language === "string")
          requestedLanguage = state.UserConfig.language;
        if (state.InstalledDepots && typeof state.InstalledDepots === "object")
          steamAppDepots = new Set(Object.keys(state.InstalledDepots));
        // MyGS fetches the public branch: a beta build is left to Steam.
        const beta = [state.UserConfig?.BetaKey, state.MountedConfig?.BetaKey].find(
          (key) => typeof key === "string" && key && key !== "public",
        );
        if (beta) throw new SafeError("Steam updates this game when it starts");
        steamAppState = state;
        record = {
          appId: id,
          installDir: path,
          platform,
          version: String(state.buildid || ""),
          files: [],
          depots: [],
          manifestHash: sha1(content),
          steamApp: true,
        };
      } else {
        const present = await exists(path);
        if (
          (await exists(this.manifestPath(path, id))) ||
          (present && (basename(path) !== id || !(await lstat(path)).isDirectory()))
        )
          throw new SafeError(
            "This folder or Steam installation is not managed by MyGS",
          );
        if (!present) {
          await mkdir(dirname(path), { recursive: true });
          await mkdir(path);
        }
        record = {
          appId: id,
          installDir: path,
          platform,
          version: "",
          files: [],
          depots: [],
          pending: true,
          ...(shared && {
            shared: true,
            usedBy: [shared.game],
            recordVersion: 1,
          }),
        };
        await this.store.saveInstall(record);
      }
      if (checking) platform = record.platform;
      const updating = !!record.manifestHash;
      if (!shared && updating && (await this.isSteamRunning()))
        throw new SafeError(
          "Close Steam before updating or verifying this MyGS installation",
        );
      if (
        checking &&
        (!record.manifestHash ||
          !record.depots.length ||
          platform !== record.platform)
      )
        throw new SafeError(
          "A registered installation is required to verify this platform",
        );
      const stage = join(path, ".mygs-partial");
      if (shared) {
        await noSymlinks(stage);
        sharedStage = stage;
      }
      progress(0, "Fetching game metadata");
      const info = shared?.info || (await this.source.appInfo(id, signal));
      const language = shared
        ? requestedLanguage
        : checking
          ? record.language || "english"
          : chooseDepotLanguage(
              info,
              platform,
              preferredArch(info, platform),
              requestedLanguage,
            );
      const usedBy = shared
        ? [...new Set([...(record.usedBy || []), shared.game])]
        : [];
      const sharedDepots = shared
        ? await this.sharedDepots(id, info, usedBy, library, records, signal)
        : undefined;
      let depots = sharedDepots
        ? [...sharedDepots.values()].map(({ depot }) => depot)
        : checking
          ? record.depots
          : await resolveDepots(
              id,
              info,
              platform,
              preferredArch(info, platform),
              language,
              (other) => this.source.appInfo(other, signal),
              new Set(),
              new Set(await this.source.owned(signal)),
              false,
              new Set(await this.source.ownedDepots?.(signal)),
            );
      if (record.steamApp) {
        // Exactly what Steam installed: a depot MyGS cannot plan is left to Steam.
        depots = depots.filter((d) => steamAppDepots.has(d.depotId));
        if (!steamAppDepots.size || depots.length !== steamAppDepots.size)
          throw new SafeError("Steam updates this game when it starts");
      }
      if (shared) {
        if (
          !record.pending &&
          record.manifestHash &&
          record.depots.length === depots.length &&
          coversDepots(record.depots, depots) &&
          (await sharedFilesPresent(record))
        ) {
          cancelled(signal);
          const installed = { ...record, usedBy };
          await this.store.saveInstall(installed);
          await rm(stage, { recursive: true, force: true });
          progress(1, "Installed");
          return { info, installed };
        }
        if (updating && (await this.isSteamRunning()))
          throw new SafeError(
            "Close Steam before updating or verifying this MyGS installation",
          );
        record = { ...record, usedBy };
        // Keep partial content attributable to every game using this copy.
        await this.store.saveInstall(record);
      }
      const launchInfo = checking ? record.launchInfo || info : info;
      const nativeExecutables =
        platform === "linux"
          ? nativeLaunchExecutables(
              launchInfo,
              preferredArch(launchInfo, platform),
              language,
            )
          : new Set<string>();
      const fileMode = (file: any) =>
        Number(file.flags || 0) & 32 || nativeExecutables.has(file.filename)
          ? 0o755
          : 0o644;
      await noSymlinks(stage);
      await mkdir(stage, { recursive: true });
      const planned: {
        file: any;
        depot: Depot;
        target: string;
        stagePath: string;
        size: number;
        staged?: boolean;
      }[] = [];
      const outputs = new Set<string>();
      for (const depot of depots) {
        cancelled(signal);
        progress(0, "Fetching depot manifests");
        const requiringGame = sharedDepots?.get(depot.depotId)?.game;
        const { manifest, contentDepot } = requiringGame
          ? await this.sharedManifest(id, requiringGame, depot, signal)
          : {
              manifest: await this.source.manifest(
                depot.appId,
                depot.depotId,
                depot.manifestId,
                signal,
              ),
              contentDepot: depot,
            };
        if (!Array.isArray(manifest.files))
          throw new SafeError("Steam depot manifest is invalid");
        for (const file of manifest.files) {
          const filename = String(file.filename || "")
            .replace(/\\/g, "/")
            .replace(/\/$/, "");
          if (filename.startsWith(".mygs-"))
            throw new SafeError("Steam depot path conflicts with helper state");
          const recorded = record.files.find((f) => f.path === filename);
          if (mode === "verify" && !recorded) continue;
          if (checking && recorded && recorded.sha1 !== file.sha_content)
            throw new SafeError(
              "Installed Steam file metadata does not match its recorded manifest",
            );
          const target = await safePath(path, filename),
            stagePath = await safePath(stage, filename);
          const flags = Number(file.flags || 0);
          if (flags & 512)
            throw new SafeError(
              "This depot requires symbolic links, which are not supported yet",
            );
          if (flags & 64) {
            await mkdir(stagePath, { recursive: true });
            continue;
          }
          // Steam mounts depots in their listed order and a later depot's file overrides an
          // earlier one's (Steamworks, Depots): a language depot replaces base files.
          // shortcut: listed order is approximated by ascending depot id (JS orders numeric
          // keys); revisit if a game lists a lower depot id after a higher one.
          if (outputs.has(filename)) {
            const earlier = planned.findIndex((p) => p.file.filename === filename);
            if (earlier >= 0) planned.splice(earlier, 1);
          }
          outputs.add(filename);
          const size = integer(file.size);
          if (
            typeof file.sha_content !== "string" ||
            !/^([a-f0-9]{40})$/i.test(file.sha_content) ||
            !Array.isArray(file.chunks)
          )
            throw new SafeError("Steam depot file checksum is missing");
          let cursor = 0;
          for (const chunk of [...file.chunks].sort(
            (a: any, b: any) => Number(a.offset) - Number(b.offset),
          )) {
            const offset = integer(chunk.offset),
              length = integer(chunk.cb_original);
            if (
              offset !== cursor ||
              !length ||
              length > 16 * 1024 * 1024 ||
              typeof chunk.sha !== "string" ||
              !/^[a-f0-9]{40}$/i.test(chunk.sha)
            )
              throw new SafeError("Steam depot chunk layout is invalid");
            cursor += length;
          }
          if (cursor !== size)
            throw new SafeError("Steam depot file has incomplete chunks");
          planned.push({
            file: { ...file, filename },
            depot: contentDepot,
            target,
            stagePath,
            size,
          });
        }
      }
      // Every file the new build lists may already be in the Steam app's copy: each is
      // checked by its checksum and replaced only when it differs.
      if (record.steamApp)
        record = {
          ...record,
          files: planned.map((p) => ({ path: p.file.filename, sha1: "" })),
        };
      const total = planned.reduce((sum, p) => sum + p.size, 0);
      progress(0, "Checking storage and existing files", {
        downloaded_bytes: 0,
        total_bytes: total,
      });
      const disk = await statfs(path);
      let needed = 0;
      for (const p of planned) {
        cancelled(signal);
        if (await exists(p.target)) {
          const owned = record.files.some((f) => f.path === p.file.filename);
          if (
            owned &&
            (Number(p.file.flags || 0) & 3 ||
              (await fileHash(p.target, signal)) === p.file.sha_content)
          )
            continue;
        }
        const allocated = (await exists(p.stagePath))
          ? Number((await lstat(p.stagePath)).blocks) * 512
          : 0;
        needed += Math.max(0, p.size - allocated);
      }
      if (Number(disk.bavail) * Number(disk.bsize) < needed)
        throw new SafeError(
          "Insufficient free space for Steam installation staging",
        );
      let completed = 0,
        transferred = 0;
      let transferStarted: number | undefined;
      const tuning = { ...TUNING, ...this.tuning };
      let reported = -Infinity;
      const report = (message: string, force = false) => {
        const now = performance.now();
        if (!force && now - reported < tuning.progressMs) return;
        reported = now;
        const elapsed =
          transferStarted === undefined
            ? 0
            : (now - transferStarted) / 1000;
        const speed =
          elapsed > 0 && transferred > 0 ? transferred / elapsed : undefined;
        progress(total ? completed / total : 1, message, {
          downloaded_bytes: completed,
          total_bytes: total,
          ...(speed
            ? {
                bytes_per_second: speed,
                eta_seconds: Math.ceil((total - completed) / speed),
              }
            : {}),
        });
      };
      // Each file is flushed once after its last chunk, plus a checkpoint
      // flush of open files every checkpointBytes of new data. Resume
      // re-reads and verifies every chunk, so unflushed data is never trusted.
      const stop = new AbortController();
      const jobSignal = AbortSignal.any([signal, stop.signal]);
      const servers = new Map<string, Promise<ContentServers>>();
      const serversFor = (app: string) => {
        let pool = servers.get(app);
        if (!pool) {
          pool = Promise.resolve()
            .then(() => this.source.servers?.(app, jobSignal) ?? [])
            .catch(() => [])
            .then((list) => new ContentServers(list));
          servers.set(app, pool);
        }
        return pool;
      };
      type Staged = {
        item: (typeof planned)[number];
        handle: Awaited<ReturnType<typeof open>>;
        remaining: number;
        dirty: boolean;
        checkpoint?: Promise<void>;
      };
      const openFiles = new Set<Staged>();
      const chunkBytes = tuning.concurrency * FULL_CHUNK_BYTES;
      const reserveChunk = downloadBudget(chunkBytes);
      const reserveFinish = downloadBudget(FILE_FINISH_CONCURRENCY);
      const finishing = new Set<Promise<void>>();
      let failure: unknown;
      const fail = (error: unknown) => {
        failure ??= error;
        stop.abort();
      };
      let unflushed = 0;
      let flushing = Promise.resolve();
      const finish = async (staged: Staged) => {
        const { item, handle } = staged;
        try {
          if (staged.checkpoint) await staged.checkpoint;
          if (jobSignal.aborted) return;
          await handle.truncate(item.size);
          if (jobSignal.aborted) return;
          await handle.datasync();
        } finally {
          await handle.close();
        }
        if (jobSignal.aborted) return;
        if (
          (await fileHash(item.stagePath, jobSignal)) !== item.file.sha_content
        )
          throw new SafeError("Steam file checksum failed");
        await chmod(item.stagePath, fileMode(item.file));
        item.staged = true;
      };
      const queueFinish = async (staged: Staged, length: number) => {
        // Checkpoints skip the file as soon as it is ready to finish.
        openFiles.delete(staged);
        const release = await reserveFinish(1);
        const task = finish(staged)
          .then(() => {
            if (!length || jobSignal.aborted) return;
            completed += length;
            report("Downloading");
          })
          .catch(fail)
          .finally(() => {
            finishing.delete(task);
            release();
          });
        finishing.add(task);
      };
      async function* chunks() {
        for (const item of planned) {
          cancelled(jobSignal);
          const { file, target, stagePath, size } = item;
          if (await exists(target)) {
            const owned = record!.files.find((f) => f.path === file.filename);
            if (!owned)
              throw new SafeError(
                "An unrelated file occupies the Steam installation path",
              );
            const mutable = Number(file.flags || 0) & 3;
            if (
              mutable ||
              (await fileHash(target, jobSignal)) === file.sha_content
            ) {
              // A correct checksum does not imply correct execute permissions.
              // Mutable user files keep their original content and permissions.
              if (!mutable) await chmod(target, fileMode(file));
              completed += size;
              report("Verifying files");
              continue;
            }
          }
          await mkdir(dirname(stagePath), { recursive: true });
          await noSymlinks(stagePath);
          const staged: Staged = {
            item,
            handle: await open(
              stagePath,
              (await exists(stagePath)) ? "r+" : "wx+",
              0o600,
            ),
            remaining: file.chunks.length,
            dirty: false,
          };
          openFiles.add(staged);
          if (!staged.remaining) await queueFinish(staged, 0);
          for (const chunk of file.chunks) yield { staged, chunk };
        }
      }
      const transfer = async (staged: Staged, chunk: any) => {
        const { depot } = staged.item;
        const offset = integer(chunk.offset),
          length = integer(chunk.cb_original);
        const buffer = Buffer.alloc(length);
        const read = await staged.handle.read(buffer, 0, length, offset);
        if (read.bytesRead !== length || sha1(buffer) !== chunk.sha) {
          transferStarted ??= performance.now();
          const pool = await serversFor(depot.appId);
          if (jobSignal.aborted) return;
          const data = await this.fetchChunk(
            depot,
            chunk.sha,
            length,
            jobSignal,
            pool,
            tuning.chunkTimeoutMs,
          );
          if (jobSignal.aborted) return;
          await staged.handle.write(data, 0, length, offset);
          staged.dirty = true;
          transferred += length;
          unflushed += length;
          if (unflushed >= tuning.checkpointBytes) {
            unflushed = 0;
            const checkpoint = flushing.then(async () => {
              for (const file of openFiles) {
                if (jobSignal.aborted) return;
                if (!file.dirty) continue;
                file.dirty = false;
                file.checkpoint = file.handle.datasync();
                try {
                  await file.checkpoint;
                } finally {
                  file.checkpoint = undefined;
                }
              }
            });
            flushing = checkpoint.catch(() => {});
            await checkpoint;
          }
        }
        return length;
      };
      const queue = chunks();
      await Promise.all(
        Array.from({ length: CHUNK_REQUEST_CAP }, async () => {
          try {
            while (!jobSignal.aborted) {
              const next = await queue.next();
              if (next.done || jobSignal.aborted) return;
              const { staged, chunk } = next.value;
              const weight =
                integer(chunk.cb_compressed ?? 0) || FULL_CHUNK_BYTES;
              if (weight > chunkBytes)
                throw new SafeError(
                  "Steam compressed chunk exceeds the download budget",
                );
              // Keep the reservation through the write to bound buffered chunks.
              const release = await reserveChunk(weight);
              let length: number | undefined;
              try {
                if (jobSignal.aborted) return;
                length = await transfer(staged, chunk);
              } finally {
                release();
              }
              if (length === undefined || jobSignal.aborted) return;
              if (--staged.remaining === 0) {
                await queueFinish(staged, length);
              } else {
                completed += length;
                report("Downloading");
              }
            }
          } catch (error) {
            fail(error);
          }
        }),
      );
      await Promise.all(finishing);
      for (const file of openFiles) {
        try {
          await file.handle.close();
        } catch (error) {
          failure ??= error;
        }
      }
      cancelled(signal);
      if (failure) throw failure;
      report(transferred ? "Downloading" : "Verifying files", true);
      await this.checkManifest(record);
      if (updating && (await this.isSteamRunning()))
        throw new SafeError(
          "Close Steam to finish this MyGS update. Verified partial data is saved",
        );
      const build =
        checking
          ? record.version
          : String(info.depots?.branches?.public?.buildid || "");
      const acf = steamAppState
        ? updatedSteamManifest(
            steamAppState,
            build,
            total,
            depots,
            Math.floor(Date.now() / 1000),
          )
        : steamManifest(
        id,
        info.common?.name || `Steam ${id}`,
        basename(path),
        build,
        total,
        this.source.steamId(),
        depots,
        language,
        platform === "windows" ? platform : undefined,
        !!shared,
      );
      const requiredPrerequisites = planned
        .filter((p) => Number(p.file.flags || 0) & 256)
        .map((p) => p.file.filename);
      if (shared && info.config?.installscript) {
        const script = String(info.config.installscript).replace(/\\/g, "/");
        await safePath(path, script);
        if (outputs.has(script) && !requiredPrerequisites.includes(script))
          requiredPrerequisites.push(script);
      }
      const files = planned.map((p) => ({
        path: p.file.filename,
        sha1: p.file.sha_content,
      }));
      if (shared) {
        // A smaller depot union leaves old files in place. Keep ownership so
        // uninstall can remove them and a later install can reuse them.
        for (const file of record.files)
          if (!outputs.has(file.path) && (await sharedFileExists(record, file.path)))
            files.push(file);
      }
      cancelled(signal);
      report("Publishing installation", true);
      if (!record.steamApp) {
        await this.store.saveInstall({ ...record, pending: true });
        if (!shared) await this.source.markPublishing?.(id);
      }
      // Publishing is deliberately non-cancellable. No helper kill is needed for pause.
      const journal = {
        ...record,
        platform,
        language,
        launchInfo,
        requiredPrerequisites,
        pending: true,
        version: build,
        depots,
        manifestContent: acf,
        manifestHash: sha1(acf),
        files,
      };
      await atomicJson(join(path, ".mygs-publish.json"), journal);
      for (const item of planned) {
        await noSymlinks(item.target);
        if (item.staged) {
          await mkdir(dirname(item.target), { recursive: true });
          if (
            (await exists(item.target)) &&
            !record.files.some((f) => f.path === item.file.filename)
          )
            throw new SafeError(
              "Steam changed the installation while files were staged",
            );
          await rename(item.stagePath, item.target);
        }
      }
      // Keep removed/modified files: they can be saves, mods or independent Steam updates.
      // The manifest is written last: an interrupted update keeps its pending flags.
      const manifestPath = this.manifestPath(path, id);
      await this.checkManifest(record);
      if (record.manifestHash) await atomicFile(manifestPath, acf);
      else {
        const prepared = manifestPath + ".mygs-prepared";
        await noSymlinks(prepared);
        await atomicFile(prepared, acf);
        // Hard linking a fully synced file is atomic and cannot overwrite an
        // independent Steam registration. An interrupted publication leaves a
        // complete ACF or only a MyGS temporary file, never a truncated ACF.
        await link(prepared, manifestPath);
        const directory = await open(dirname(manifestPath), "r");
        try {
          await directory.sync();
        } finally {
          await directory.close();
        }
        await unlink(prepared);
      }
      const installed: Install = {
        appId: id,
        installDir: path,
        platform,
        version: build,
        files: journal.files,
        depots,
        manifestHash: journal.manifestHash,
        pending: false,
        language: journal.language,
        launchInfo: journal.launchInfo,
        requiredPrerequisites: journal.requiredPrerequisites,
        ...(shared && { shared: true, usedBy: record.usedBy, recordVersion: 1 }),
      };
      if (record.steamApp) installed.steamApp = true;
      else await this.store.saveInstall(installed);
      await rm(join(path, ".mygs-publish.json"), { force: true });
      await rm(stage, { recursive: true, force: true });
      progress(1, "Installed");
      return { info, installed };
    } catch (error) {
      if (sharedStage) {
        await noSymlinks(sharedStage);
        await rm(sharedStage, { recursive: true, force: true });
      }
      throw error;
    } finally {
      await unlock();
    }
  }
  private async finishUninstall(record: Install) {
    const path = this.destination(record.installDir);
    await noSymlinks(path);
    if (await this.isSteamRunning())
      throw new SafeError(
        "Close Steam before uninstalling this MyGS installation",
      );
    const acf = this.manifestPath(path, record.appId);
    const folders = new Set<string>();
    let files = record.files;
    if (record.shared) {
      const journal = join(path, ".mygs-publish.json");
      await noSymlinks(journal);
      if (await exists(journal)) {
        const staged = JSON.parse(await readFile(journal, "utf8")) as Install;
        if (
          staged.appId !== record.appId ||
          staged.installDir !== path ||
          !Array.isArray(staged.files)
        )
          throw new SafeError("Steam publication recovery state is invalid");
        files = [...files, ...staged.files];
        await noSymlinks(acf);
        if (
          staged.manifestHash &&
          (await exists(acf)) &&
          sha1(await readFile(acf)) === staged.manifestHash
        )
          record = { ...record, manifestHash: staged.manifestHash };
      }
    }
    await this.checkManifest(record);
    await this.store.saveInstall({
      ...record,
      pending: true,
      uninstalling: true,
    });
    if (record.shared) {
      const stage = join(path, ".mygs-partial");
      await noSymlinks(stage);
      await rm(stage, { recursive: true, force: true });
    } else {
      await this.source.markPublishing?.(record.appId);
    }
    const targets: { target: string; sha1: string }[] = [];
    for (const file of files) {
      const target = await safePath(path, file.path);
      for (let d = dirname(target); d.startsWith(path + "/"); d = dirname(d))
        folders.add(d);
      targets.push({ target, sha1: file.sha1 });
    }
    let next = 0;
    await Promise.all(
      Array.from({ length: UNINSTALL_CONCURRENCY }, async () => {
        while (next < targets.length) {
          const { target, sha1 } = targets[next++];
          if (
            (await exists(target)) &&
            (await lstat(target)).isFile() &&
            (await fileHash(target)) === sha1
          )
            await unlink(target);
        }
      }),
    );
    if (record.shared) await rm(join(path, ".mygs-publish.json"), { force: true });
    for (const folder of [...folders].sort((a, b) => b.length - a.length))
      await rmdir(folder).catch(() => {});
    // Games can create empty folders outside the recorded depot tree.
    await removeEmptyFolders(path);
    if (record.manifestHash && (await exists(acf))) {
      await unlink(acf);
      const directory = await open(dirname(acf), "r");
      try {
        await directory.sync();
      } finally {
        await directory.close();
      }
    }
    const pending = {
      ...record,
      pending: true,
      uninstalling: false,
      manifestHash: undefined,
      depots: [],
      version: "",
    };
    await this.store.saveInstall(pending);
    return pending;
  }
  // A record that never published, or whose uninstall finished, holds no MyGS data once its
  // folder has no staged files or publish journal, so an install elsewhere replaces it.
  private async abandoned(record: Install) {
    if (!record.pending || record.uninstalling || record.manifestHash)
      return false;
    const path = this.destination(record.installDir);
    try {
      await noSymlinks(path);
      // A missing library folder (a drive that is not mounted) may still hold staged files.
      if (!(await lstat(dirname(path)).catch(() => null))?.isDirectory())
        return false;
      for (const name of [".mygs-partial", ".mygs-publish.json"])
        if (await exists(join(path, name))) return false;
      return true;
    } catch {
      return false;
    }
  }
  // Storage cleanup: drops the record of an install that never published once its
  // staged files are gone, and its empty folder, so a new install elsewhere is not refused.
  async forget(id: string) {
    id = appId(id);
    const unlock = await this.store.lock(`app-${id}`);
    try {
      const record = (await this.store.installs())[id];
      if (
        !record ||
        record.shared ||
        !record.pending ||
        record.uninstalling ||
        record.manifestHash
      )
        return { forgotten: false };
      const path = this.destination(record.installDir);
      await noSymlinks(path);
      // A missing library folder (a drive that is not mounted) may still hold staged files.
      if (!(await lstat(dirname(path)).catch(() => null))?.isDirectory())
        return { forgotten: false };
      try {
        await rmdir(path);
      } catch (e: any) {
        // Anything left in the folder keeps the folder and its record.
        if (e.code !== "ENOENT") return { forgotten: false };
      }
      await this.store.deleteInstall(id);
      return { forgotten: true };
    } finally {
      await unlock();
    }
  }
  async uninstall(id: string) {
    id = appId(id);
    const unlock = await this.store.lock(`app-${id}`);
    try {
      const record = (await this.store.installs())[id];
      if (!record || record.shared)
        throw new SafeError("This Steam installation is not managed by MyGS");
      await this.finishUninstall(record);
      const records = await this.store.installs();
      for (const [key, shared] of Object.entries(records)) {
        if (
          !shared.shared ||
          (!shared.usedBy?.includes(id) &&
            !(libraryRoot(shared.installDir) === libraryRoot(record.installDir) &&
              record.launchInfo &&
              needsShared(record, shared.appId, record.launchInfo)))
        )
          continue;
        const release = await this.store.lock(`app-${shared.appId}`);
        try {
          const current = await this.store.installs();
          const latest = current[key];
          if (!latest?.shared) continue;
          const library = libraryRoot(latest.installDir);
          // Games can reuse an already-current copy at launch without updating usedBy.
          const usedBy = Object.values(current)
            .filter(
              (game) =>
                sharedGame(game) &&
                libraryRoot(game.installDir) === library &&
                (game.launchInfo
                  ? needsShared(game, latest.appId, game.launchInfo)
                  : latest.usedBy?.includes(game.appId)),
            )
            .map((game) => game.appId);
          if (usedBy.length) await this.store.saveInstall({ ...latest, usedBy });
          else {
            await this.finishUninstall(latest);
            await this.store.deleteInstall(key);
          }
        } finally {
          await release();
        }
      }
      return { uninstalled: true, preserved_saves: true };
    } finally {
      await unlock();
    }
  }
  /** After an uninstall is fully recorded: the record holds no MyGS files any more, so it goes even when
   * the folder stays for files the game wrote; kept, it would hide a Steam client install of the game. */
  async dropUninstalled(id: string) {
    id = appId(id);
    const unlock = await this.store.lock(`app-${id}`);
    try {
      const record = (await this.store.installs())[id];
      // shortcut: a host restart between this delete and the job's end makes its rerun fail as unmanaged; rare, the owner can retry from Steam.
      if (record && (await this.abandoned(record)))
        await this.store.deleteInstall(id);
    } finally {
      await unlock();
    }
  }
}
