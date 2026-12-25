// SPDX-License-Identifier: MIT
// Import authenticated depot content only; external installations are never adopted.
import { createHash, randomUUID } from "node:crypto";
import { constants } from "node:fs";
import {
  chmod,
  link,
  lstat,
  mkdir,
  open,
  readFile,
  readdir,
  rename,
  rm,
  statfs,
  unlink,
} from "node:fs/promises";
import {
  basename,
  dirname,
  isAbsolute,
  join,
  relative,
  resolve,
  sep,
} from "node:path";
import { fileHash, type ContentSource } from "./installer";
import { appId, steamManifest, toGame, type AppInfo } from "./metadata";
import {
  atomicFile,
  exists,
  noSymlinks,
  safePath,
  SafeError,
  StateStore,
  type Depot,
  type Install,
  type Platform,
} from "./storage";

const hash = (data: Buffer | string) =>
  createHash("sha1").update(data).digest("hex");
const cancelled = (signal: AbortSignal) => {
  if (signal.aborted)
    throw new SafeError("Import cancelled. Verified partial files are saved");
};
const integer = (value: unknown) => {
  const number = Number(value);
  if (!Number.isSafeInteger(number) || number < 0)
    throw new SafeError("Invalid Steam depot size or offset");
  return number;
};

// Source metadata is untrusted. Reject duplicates, unquoted tokens and deep nesting.
export function parseImportManifest(text: string): Record<string, any> {
  const invalid = () => new SafeError("Steam installation manifest is invalid");
  if (Buffer.byteLength(text) > 2 * 1024 * 1024 || text.includes("\0"))
    throw invalid();
  let cursor = 0;
  const space = () => {
    while (cursor < text.length) {
      if (/\s/.test(text[cursor])) cursor++;
      else if (text.slice(cursor, cursor + 2) === "//") {
        while (cursor < text.length && text[cursor] !== "\n") cursor++;
      } else break;
    }
  };
  const token = () => {
    space();
    if (text[cursor++] !== '"') throw invalid();
    let value = "";
    while (cursor < text.length) {
      const char = text[cursor++];
      if (char === '"') return value;
      if (char === "\\") {
        if (cursor === text.length) throw invalid();
        value += text[cursor++];
      } else value += char;
    }
    throw invalid();
  };
  const object = (nested: boolean, depth: number): Record<string, any> => {
    if (depth > 16) throw invalid();
    const result = Object.create(null);
    for (;;) {
      space();
      if (cursor === text.length) {
        if (nested) throw invalid();
        return result;
      }
      if (text[cursor] === "}") {
        if (!nested) throw invalid();
        cursor++;
        return result;
      }
      const key = token();
      if (Object.hasOwn(result, key)) throw invalid();
      space();
      if (text[cursor] === "{") {
        cursor++;
        result[key] = object(true, depth + 1);
      } else result[key] = token();
    }
  };
  return object(false, 0);
}

function installationIdentity(text: string) {
  const state = parseImportManifest(text).AppState;
  if (!state || typeof state !== "object")
    throw new SafeError("Steam installation manifest is invalid");
  const depots =
    state.InstalledDepots && typeof state.InstalledDepots === "object"
      ? Object.entries(state.InstalledDepots)
          .sort(([a], [b]) => a.localeCompare(b))
          .map(([id, value]: [string, any]) => [id, value?.manifest])
      : null;
  // Steam can change LastPlayed/LastOwner without changing installed content.
  return hash(
    JSON.stringify([
      state.appid,
      state.installdir,
      state.buildid,
      integer(state.StateFlags),
      state.UserConfig?.platform_override_source || "",
      state.UserConfig?.language || "english",
      depots,
    ]),
  );
}

interface Chunk {
  sha: string;
  offset: number;
  length: number;
}
interface PlannedFile {
  path: string;
  sha1: string;
  size: number;
  flags: number;
  chunks: Chunk[];
}
interface ImportJournal {
  version: 1;
  appId: string;
  sourceDir: string;
  sourceManifestHash: string;
  destinationLibrary: string;
  installDir: string;
  stage: string;
  phase: "copying" | "publishing";
  planHash?: string;
  record?: Install;
  manifestContent?: string;
  publishPlan?: PlannedFile[];
}
function absolute(path: string) {
  if (
    typeof path !== "string" ||
    !isAbsolute(path) ||
    resolve(path) !== path ||
    path === sep ||
    path.includes("\0")
  )
    throw new SafeError(
      "Choose an absolute installation folder without symbolic links",
    );
  return path;
}
function within(parent: string, path: string) {
  const rel = relative(parent, path);
  return (
    !rel || (!rel.startsWith(".." + sep) && rel !== ".." && !isAbsolute(rel))
  );
}
async function readManifest(path: string) {
  await noSymlinks(path);
  const stat = await lstat(path);
  if (!stat.isFile() || stat.size > 2 * 1024 * 1024)
    throw new SafeError("Steam installation manifest is invalid");
  return readFile(path, "utf8");
}

export class Importer {
  constructor(
    private store: StateStore,
    private source: ContentSource,
  ) {}
  async import(
    id: string,
    sourceDir: string,
    destinationLibrary: string,
    platform: Platform | undefined,
    signal: AbortSignal,
    progress: (n: number, message: string) => void,
  ) {
    id = appId(id);
    sourceDir = absolute(sourceDir);
    destinationLibrary = absolute(destinationLibrary);
    if (
      basename(dirname(sourceDir)) !== "common" ||
      basename(dirname(dirname(sourceDir))) !== "steamapps" ||
      basename(sourceDir).startsWith(".")
    )
      throw new SafeError("Choose the existing game's steamapps/common folder");
    if (
      within(sourceDir, destinationLibrary) ||
      within(destinationLibrary, sourceDir)
    )
      throw new SafeError(
        "Choose a separate MyGS library for the independent copy",
      );
    const unlock = await this.store.lock(`app-${id}`);
    try {
      cancelled(signal);
      await noSymlinks(destinationLibrary);
      const owned = new Set(await this.source.owned(signal));
      if (!owned.has(id))
        throw new SafeError(
          "The connected Steam account does not own this game",
        );
      const installDir = join(
        destinationLibrary,
        "steamapps/common",
        basename(sourceDir),
      );
      const acfPath = join(
          destinationLibrary,
          "steamapps",
          `appmanifest_${id}.acf`,
        ),
        journalName = `import-${id}.json`;
      let journal = await this.store.read<ImportJournal | null>(
        journalName,
        null,
      );
      if (
        journal &&
        (journal.version !== 1 ||
          journal.appId !== id ||
          journal.sourceDir !== sourceDir ||
          journal.destinationLibrary !== destinationLibrary ||
          journal.installDir !== installDir ||
          dirname(journal.stage) !== dirname(installDir) ||
          !basename(journal.stage).startsWith(`.mygs-import-${id}-`))
      )
        throw new SafeError(
          "The import selection changed. Discard the unfinished import before choosing another source or destination",
        );
      if (journal?.phase === "publishing") {
        if (!Array.isArray(journal.publishPlan))
          throw new SafeError("Steam import publication state is invalid");
        return await this.publish(
          journal,
          journal.publishPlan,
          await this.source.appInfo(id, signal),
          progress,
        );
      }
      await noSymlinks(sourceDir);
      if (!(await lstat(sourceDir)).isDirectory())
        throw new SafeError("The existing game folder is unavailable");
      const sourceManifestPath = join(
        dirname(dirname(sourceDir)),
        `appmanifest_${id}.acf`,
      );
      const original = await readManifest(sourceManifestPath),
        state = parseImportManifest(original).AppState;
      if (
        !state ||
        state.appid !== id ||
        state.installdir !== basename(sourceDir) ||
        integer(state.StateFlags) !== 4 ||
        !/^\d+$/.test(state.buildid || "")
      )
        throw new SafeError(
          "The existing Steam installation is incomplete or does not match this game. Verify it in Steam first",
        );
      const info = await this.source.appInfo(id, signal);
      const language = String(
        state.UserConfig?.language || "english",
      ).toLowerCase();
      if (!/^[a-z0-9_]{2,32}$/.test(language))
        throw new SafeError("The source Steam language is invalid");
      const recordedPlatform = state.UserConfig?.platform_override_source;
      if (recordedPlatform && platform && recordedPlatform !== platform)
        throw new SafeError(
          "The selected platform does not match the installed Steam content",
        );
      platform ||= recordedPlatform || toGame(id, info).platform;
      if (platform !== "linux" && platform !== "windows")
        throw new SafeError(
          "Choose the installed game's Linux or Windows platform",
        );
      const depots = await this.depots(
        id,
        state.InstalledDepots,
        info,
        owned,
        platform,
        signal,
      );

      const records = await this.store.installs();
      if (records[id] && (!journal || records[id].installDir !== installDir))
        throw new SafeError(
          "This game already has a MyGS-managed installation",
        );
      if (
        journal &&
        (journal.version !== 1 ||
          journal.appId !== id ||
          journal.sourceDir !== sourceDir ||
          journal.destinationLibrary !== destinationLibrary ||
          journal.installDir !== installDir ||
          journal.sourceManifestHash !== installationIdentity(original) ||
          dirname(journal.stage) !== dirname(installDir) ||
          !basename(journal.stage).startsWith(`.mygs-import-${id}-`))
      )
        throw new SafeError(
          "The source or destination changed since this import began. Restore the original selection before resuming",
        );
      if (!journal) {
        if ((await exists(installDir)) || (await exists(acfPath)))
          throw new SafeError(
            "The destination already contains this game. Choose a separate MyGS library",
          );
        journal = {
          version: 1,
          appId: id,
          sourceDir,
          sourceManifestHash: installationIdentity(original),
          destinationLibrary,
          installDir,
          stage: join(dirname(installDir), `.mygs-import-${id}-${randomUUID()}`),
          phase: "copying",
        };
        await this.store.save(journalName, journal);
      }
      await noSymlinks(journal.stage);
      await noSymlinks(installDir);
      await noSymlinks(acfPath);
      const planned = await this.plan(depots, signal);
      if (!planned.some((file) => !(file.flags & 64)))
        throw new SafeError(
          "No independently verifiable game files are available to import",
        );
      const planHash = hash(JSON.stringify(planned));
      if (journal.planHash && journal.planHash !== planHash)
        throw new SafeError(
          "The recorded Steam depot content changed. Restart the import after verifying the source in Steam",
        );
      journal.planHash = planHash;
      await this.store.save(journalName, journal);
      if (journal.phase === "copying") {
        if ((await exists(installDir)) || (await exists(acfPath)))
          throw new SafeError(
            "The destination changed while importing. Choose a separate MyGS library",
          );
        await noSymlinks(journal.stage);
        await mkdir(journal.stage, { recursive: true, mode: 0o700 });
        await this.copy(sourceDir, journal.stage, planned, signal, progress);
        cancelled(signal);
        if (
          installationIdentity(await readManifest(sourceManifestPath)) !==
          installationIdentity(original)
        )
          throw new SafeError(
            "Steam changed the source build during import. Verify the source in Steam before restarting",
          );
        const total = planned.reduce((sum, file) => sum + file.size, 0);
        const acf = steamManifest(
          id,
          info.common?.name || `Steam ${id}`,
          basename(sourceDir),
          state.buildid,
          total,
          this.source.steamId(),
          depots,
          language,
          platform,
        );
        journal = {
          ...journal,
          phase: "publishing",
          manifestContent: acf,
          publishPlan: planned.map((file) => ({ ...file, chunks: [] })),
          record: {
            appId: id,
            installDir,
            platform,
            language,
            version: state.buildid,
            pending: false,
            depots,
            files: planned
              .filter((file) => !(file.flags & 64))
              .map(({ path, sha1 }) => ({ path, sha1 })),
            manifestHash: hash(acf),
            launchInfo: info,
            requiredPrerequisites: planned
              .filter((file) => file.flags & 256)
              .map((file) => file.path),
          },
        };
        await this.store.save(journalName, journal);
      }
      return await this.publish(journal, planned, info, progress);
    } finally {
      await unlock();
    }
  }
  private async publish(
    journal: ImportJournal,
    planned: PlannedFile[],
    info: AppInfo,
    progress: (n: number, message: string) => void,
  ) {
    const id = journal.appId,
      installDir = journal.installDir,
      journalName = `import-${id}.json`;
    const acfPath = join(
      journal.destinationLibrary,
      "steamapps",
      `appmanifest_${id}.acf`,
    );
    const existing = (await this.store.installs())[id];
    if (existing && existing.installDir !== installDir)
      throw new SafeError(
        "This game already has another MyGS-managed installation",
      );
    await noSymlinks(journal.stage);
    await noSymlinks(installDir);
    await noSymlinks(acfPath);
    // Publication is recoverable and non-cancellable after its journal is durable.
    const record = journal.record;
    if (
      !record ||
      record.appId !== id ||
      record.installDir !== installDir ||
      record.manifestHash !== hash(journal.manifestContent || "") ||
      JSON.stringify(record.files) !==
        JSON.stringify(
          planned
            .filter((file) => !(file.flags & 64))
            .map(({ path, sha1 }) => ({ path, sha1 })),
        )
    )
      throw new SafeError("Steam import publication state is invalid");
    await this.source.markPublishing?.(id);
    if (await exists(journal.stage)) {
      if ((await exists(installDir)) || (await exists(acfPath)))
        throw new SafeError(
          "The destination changed before import publication",
        );
      await this.verify(journal.stage, planned);
      await noSymlinks(journal.stage);
      await noSymlinks(installDir);
      await rename(journal.stage, installDir);
      await this.syncDirectory(dirname(installDir));
    }
    await this.verify(installDir, planned);
    if (await exists(acfPath)) {
      if (hash(await readManifest(acfPath)) !== record.manifestHash)
        throw new SafeError(
          "Steam changed the imported installation. Manage it in Steam",
        );
    } else {
      const prepared = `${acfPath}.mygs-import-${randomUUID()}`;
      await atomicFile(prepared, journal.manifestContent!);
      await noSymlinks(prepared);
      await noSymlinks(acfPath);
      await link(prepared, acfPath);
      await this.syncDirectory(dirname(acfPath));
      await unlink(prepared);
    }
    await this.store.saveInstall(record);
    await rm(join(this.store.root, journalName));
    progress(1, "Imported and verified");
    return {
      ...toGame(id, info, record),
      import_summary: {
        files: planned.filter((file) => !(file.flags & 64)).length,
        bytes: planned.reduce((n, f) => n + f.size, 0),
        original_preserved: true,
        independent_copy: true,
      },
    };
  }

  // Explicit owner action detaches unfinished staging. Retain partial files so a
  // save/mod manually placed there is never destroyed by recovery cleanup.
  async discard(id: string) {
    id = appId(id);
    const unlock = await this.store.lock(`app-${id}`);
    try {
      const name = `import-${id}.json`,
        journal = await this.store.read<ImportJournal | null>(name, null);
      if (!journal) return { discarded: true, partial_preserved: false };
      if (
        journal.appId !== id ||
        journal.version !== 1 ||
        dirname(journal.stage) !== dirname(journal.installDir) ||
        !basename(journal.stage).startsWith(`.mygs-import-${id}-`)
      )
        throw new SafeError("Steam import recovery state is invalid");
      if (
        (await exists(journal.installDir)) ||
        (await exists(
          join(
            journal.destinationLibrary,
            "steamapps",
            `appmanifest_${id}.acf`,
          ),
        ))
      )
        throw new SafeError(
          "Resume this import to finish its published copy before starting another import",
        );
      const partial_preserved = await exists(journal.stage);
      // Only an explicit discard of an unpublished copy may clear the launch fence.
      // Published or partly published targets retain it until verified recovery.
      await this.source.clearPublishing?.(id);
      await rm(join(this.store.root, name));
      return { discarded: true, partial_preserved };
    } finally {
      await unlock();
    }
  }
  private async depots(
    id: string,
    installed: unknown,
    info: AppInfo,
    owned: Set<string>,
    platform: Platform,
    signal: AbortSignal,
  ): Promise<Depot[]> {
    if (
      !installed ||
      typeof installed !== "object" ||
      Array.isArray(installed) ||
      !Object.keys(installed).length
    )
      throw new SafeError(
        "This installation has no recorded depot versions. Verify it in Steam first",
      );
    const result: Depot[] = [];
    for (const [depotId, recorded] of Object.entries(installed)) {
      appId(depotId);
      let origin = id,
        entry = info.depots?.[depotId];
      if (
        !entry ||
        typeof entry !== "object" ||
        (entry.dlcappid &&
          String(entry.dlcappid) !== id &&
          !owned.has(String(entry.dlcappid)))
      )
        throw new SafeError(
          "An installed depot is not authorized for the connected account",
        );
      if (
        entry.config?.oslist &&
        !String(entry.config.oslist).split(",").includes(platform)
      )
        throw new SafeError(
          "The selected platform does not match the installed Steam depots",
        );
      if (Number(entry.sharedinstall || 0) === 1)
        throw new SafeError(
          "This installation includes a shared Steam tool. Install that tool separately before importing",
        );
      const seen = new Set<string>();
      while (entry.depotfromapp && !entry.manifests?.public) {
        origin = appId(String(entry.depotfromapp));
        if (seen.has(origin))
          throw new SafeError("Steam shared depot reference is cyclic");
        seen.add(origin);
        entry = (await this.source.appInfo(origin, signal)).depots?.[depotId];
        if (!entry)
          throw new SafeError("The recorded shared depot is unavailable");
      }
      const manifest = (recorded as any)?.manifest;
      if (typeof manifest !== "string" || !/^[1-9][0-9]{0,19}$/.test(manifest))
        throw new SafeError(
          "This installation has no valid depot manifest identity. Verify it in Steam first",
        );
      result.push({
        appId: origin,
        depotId,
        manifestId: manifest,
        size: integer((recorded as any).size || 0),
      });
    }
    return result;
  }
  private async plan(
    depots: Depot[],
    signal: AbortSignal,
  ): Promise<PlannedFile[]> {
    const files: PlannedFile[] = [],
      outputs = new Set<string>();
    for (const depot of depots) {
      cancelled(signal);
      let manifest;
      try {
        manifest = await this.source.manifest(
          depot.appId,
          depot.depotId,
          depot.manifestId,
          signal,
        );
      } catch (error) {
        cancelled(signal);
        if (error instanceof SafeError) throw error;
        throw new SafeError(
          "Steam could not provide the installed depot version. Retry the connection or verify the original installation in Steam",
        );
      }
      if (!Array.isArray(manifest.files))
        throw new SafeError("Steam depot manifest is invalid");
      for (const entry of manifest.files) {
        const path = String(entry.filename || "")
          .replace(/\\/g, "/")
          .replace(/\/$/, "");
        await safePath("/mygs-import-path-validation", path);
        if (path.split("/").some((part) => part.startsWith(".mygs-")))
          throw new SafeError("Steam depot path conflicts with import state");
        const flags = integer(entry.flags || 0);
        if (flags & 512)
          throw new SafeError(
            "This depot requires symbolic links and cannot be imported safely yet",
          );
        if (flags & 3) continue; // Mutable user configuration is never imported.
        if (flags & 64) {
          if (!files.some((file) => file.path === path && file.flags & 64))
            files.push({ path, sha1: hash(""), size: 0, flags, chunks: [] });
          continue;
        }
        if (outputs.has(path))
          throw new SafeError(
            "Steam depots contain overlapping files and cannot be imported safely yet",
          );
        outputs.add(path);
        const size = integer(entry.size),
          sha1 = entry.sha_content;
        if (
          typeof sha1 !== "string" ||
          !/^[a-f0-9]{40}$/i.test(sha1) ||
          !Array.isArray(entry.chunks)
        )
          throw new SafeError("Steam depot file checksum is missing");
        const chunks: Chunk[] = entry.chunks
          .map((chunk: any) => ({
            sha: chunk.sha,
            offset: integer(chunk.offset),
            length: integer(chunk.cb_original),
          }))
          .sort((a: Chunk, b: Chunk) => a.offset - b.offset);
        let cursor = 0;
        for (const chunk of chunks) {
          if (
            chunk.offset !== cursor ||
            !chunk.length ||
            chunk.length > 16 * 1024 * 1024 ||
            typeof chunk.sha !== "string" ||
            !/^[a-f0-9]{40}$/i.test(chunk.sha)
          )
            throw new SafeError("Steam depot chunk layout is invalid");
          cursor += chunk.length;
        }
        if (cursor !== size)
          throw new SafeError("Steam depot file has incomplete chunks");
        files.push({ path, sha1: sha1.toLowerCase(), size, flags, chunks });
      }
    }
    return files;
  }
  private async copy(
    sourceDir: string,
    stage: string,
    files: PlannedFile[],
    signal: AbortSignal,
    progress: (n: number, message: string) => void,
  ) {
    const total = files.reduce((sum, file) => sum + file.size, 0),
      disk = await statfs(stage);
    let needed = 0;
    for (const file of files) {
      if (file.flags & 64) continue;
      const path = await safePath(stage, file.path);
      needed += Math.max(
        0,
        file.size -
          ((await exists(path)) ? Number((await lstat(path)).blocks) * 512 : 0),
      );
    }
    if (Number(disk.bavail) * Number(disk.bsize) < needed)
      throw new SafeError(
        "Insufficient free space for the independent Steam copy",
      );
    let completed = 0;
    for (const file of files) {
      cancelled(signal);
      const target = await safePath(stage, file.path);
      if (file.flags & 64) {
        await noSymlinks(target);
        await mkdir(target, { recursive: true });
        continue;
      }
      const source = await safePath(sourceDir, file.path);
      const sourceStat = await lstat(source).catch(() => null);
      if (!sourceStat?.isFile() || sourceStat.size !== file.size)
        throw new SafeError(
          `A required game file is missing or changed (${file.path}). Verify the original installation in Steam, then retry`,
        );
      await noSymlinks(target);
      await mkdir(dirname(target), { recursive: true });
      const input = await open(
        source,
        constants.O_RDONLY | constants.O_NOFOLLOW,
      );
      let output;
      try {
        output = await open(
          target,
          constants.O_RDWR |
            constants.O_NOFOLLOW |
            ((await exists(target)) ? 0 : constants.O_CREAT | constants.O_EXCL),
          0o600,
        );
        if (
          !(await input.stat()).isFile() ||
          !(await output.stat()).isFile() ||
          (await output.stat()).nlink !== 1
        )
          throw new SafeError(
            "The import path is not an independent regular file",
          );
        for (const chunk of file.chunks) {
          cancelled(signal);
          const data = Buffer.alloc(chunk.length),
            present = await output.read(data, 0, data.length, chunk.offset);
          if (
            present.bytesRead !== data.length ||
            hash(data) !== chunk.sha.toLowerCase()
          ) {
            const copied = await input.read(data, 0, data.length, chunk.offset);
            if (
              copied.bytesRead !== data.length ||
              hash(data) !== chunk.sha.toLowerCase()
            )
              throw new SafeError(
                `A game file failed verification (${file.path}). Verify the original installation in Steam, then retry`,
              );
            await output.write(data, 0, data.length, chunk.offset);
            await output.datasync();
          }
          completed += chunk.length;
          progress(total ? completed / total : 1, "Copying and verifying");
        }
        await output.truncate(file.size);
        await output.sync();
      } finally {
        await input.close();
        await output?.close();
      }
      if ((await fileHash(target, signal)) !== file.sha1)
        throw new SafeError("The independent copy failed file verification");
      await noSymlinks(target);
      await chmod(target, file.flags & 32 ? 0o755 : 0o644);
    }
  }
  private async verify(directory: string, files: PlannedFile[]) {
    await noSymlinks(directory);
    const expected = new Set(
        files.filter((file) => !(file.flags & 64)).map((file) => file.path),
      ),
      directories = new Set<string>();
    for (const file of files) {
      if (file.flags & 64) directories.add(file.path);
      const parts = file.path.split("/");
      for (let index = 1; index < parts.length; index++)
        directories.add(parts.slice(0, index).join("/"));
    }
    const inspect = async (prefix: string) => {
      const path = prefix ? await safePath(directory, prefix) : directory;
      for (const entry of await readdir(path, { withFileTypes: true })) {
        const name = prefix ? `${prefix}/${entry.name}` : entry.name;
        await safePath(directory, name);
        if (entry.isDirectory() && directories.has(name)) await inspect(name);
        else if (!entry.isFile() || !expected.has(name))
          throw new SafeError(
            "The independent copy contains unrelated files. Remove them from the import staging folder before resuming",
          );
      }
      await this.syncDirectory(path);
    };
    await inspect("");
    for (const file of files) {
      const path = await safePath(directory, file.path),
        stat = await lstat(path);
      if (file.flags & 64) {
        if (!stat.isDirectory())
          throw new SafeError("A required imported directory is missing");
        continue;
      }
      if (
        !stat.isFile() ||
        stat.nlink !== 1 ||
        stat.size !== file.size ||
        (await fileHash(path)) !== file.sha1
      )
        throw new SafeError(
          "The independent copy changed before publication. Retry the import",
        );
    }
  }
  private async syncDirectory(path: string) {
    const directory = await open(path, "r");
    try {
      await directory.sync();
    } finally {
      await directory.close();
    }
  }
}
