// SPDX-License-Identifier: MIT
// Moves a MyGS Steam install to another Steam library. The host checks the
// destination first (space, writability, not inside the install); this re-checks what can
// change in between, under the app lock, and keeps the old install playable until the new
// one is complete.
import {
  chmod,
  lstat,
  mkdir,
  open,
  readFile,
  readdir,
  readlink,
  rename,
  rm,
  symlink,
  unlink,
} from "node:fs/promises";
import { basename, dirname, isAbsolute, join, resolve } from "node:path";
import { appId } from "./metadata";
import {
  atomicFile,
  exists,
  noSymlinks,
  SafeError,
  StateStore,
  type Install,
} from "./storage";
import { steamRunning } from "./installer";
import type { ReportProgress } from "./protocol";

function cancelled(signal: AbortSignal) {
  if (signal.aborted) throw new SafeError("Operation cancelled", "cancelled");
}

function libraryFolder(path: unknown) {
  if (
    typeof path !== "string" ||
    !isAbsolute(path) ||
    resolve(path) !== path ||
    basename(dirname(path)) !== "common" ||
    basename(dirname(dirname(path))) !== "steamapps" ||
    basename(path).startsWith(".")
  )
    throw new SafeError(
      "Choose a folder under a Steam library steamapps/common folder",
    );
  return path;
}

async function syncFolder(path: string) {
  const handle = await open(path, "r");
  try {
    await handle.sync();
  } finally {
    await handle.close();
  }
}

/** Copies one file, answering a cancel between reads, and flushes it to disk. */
async function copyFile(from: string, to: string, signal: AbortSignal) {
  const input = await open(from, "r");
  try {
    const output = await open(to, "wx", 0o600);
    try {
      const buffer = Buffer.allocUnsafe(1 << 20);
      for (let position = 0; ; ) {
        cancelled(signal);
        const { bytesRead } = await input.read(
          buffer,
          0,
          buffer.length,
          position,
        );
        if (!bytesRead) break;
        for (let written = 0; written < bytesRead; ) {
          const length = bytesRead - written;
          const at = position + written;
          written += (await output.write(buffer, written, length, at))
            .bytesWritten;
        }
        position += bytesRead;
      }
      await output.datasync();
    } finally {
      await output.close();
    }
  } finally {
    await input.close();
  }
}

/** Written into a cross-disk copy before it takes the target's name; holds the source path. */
const MARK = ".mygs-moved-from";

const copyFolder = (target: string, id: string) =>
  join(dirname(target), `.mygs-move-${id}`);

const acfOf = (folder: string, id: string) =>
  join(dirname(dirname(folder)), `appmanifest_${id}.acf`);

async function identity(path: string, directory: boolean) {
  try {
    const meta = await lstat(path, { bigint: true });
    if (directory ? !meta.isDirectory() : !meta.isFile())
      throw new SafeError("The Steam move path changed");
    return `${meta.dev}:${meta.ino}`;
  } catch (error: any) {
    if (error?.code === "ENOENT") return undefined;
    throw error;
  }
}

/** Measures copy progress and records the newest source inode change, without following links. */
async function tally(path: string): Promise<{ bytes: number; stamp: bigint }> {
  const meta = await lstat(path, { bigint: true });
  let stamp = meta.ctimeNs;
  let bytes = meta.isFile() ? Number(meta.size) : 0;
  if (meta.isDirectory()) {
    for (const name of await readdir(path)) {
      const child = await tally(join(path, name));
      bytes += child.bytes;
      if (child.stamp > stamp) stamp = child.stamp;
    }
  }
  return { bytes, stamp };
}

export class Mover {
  constructor(
    private store: StateStore,
    private isSteamRunning = steamRunning,
    private renameFolder: (from: string, to: string) => Promise<void> = rename,
  ) {}

  async move(
    id: string,
    target: string,
    signal: AbortSignal,
    progress: ReportProgress,
  ): Promise<Install> {
    id = appId(id);
    target = libraryFolder(target);
    const unlock = await this.store.lock(`app-${id}`);
    try {
      let record = (await this.store.installs())[id];
      if (
        !record ||
        !record.manifestHash ||
        record.pending ||
        record.uninstalling
      )
        throw new SafeError("Install this game with MyGS before moving it");
      // Any interrupted move finishes first, so its finished copy is never left behind.
      if (record.moveCleanup) record = await this.finishCopy(record);
      if (record.movingTo) record = await this.resume(record);
      if (record.installDir === target) {
        progress(1, "Moved");
        return record;
      }
      const from = libraryFolder(record.installDir);
      if (target.startsWith(from + "/"))
        throw new SafeError("Choose a folder outside the game's folder");
      await noSymlinks(from);
      await noSymlinks(target);
      if (await exists(target))
        throw new SafeError("That folder already holds a folder with this name");
      const [oldAcf, newAcf] = [acfOf(from, id), acfOf(target, id)];
      if (await exists(newAcf))
        throw new SafeError("That Steam library already lists this game");
      if (await this.isSteamRunning())
        throw new SafeError("Close Steam before moving this MyGS installation");
      progress(0, "Moving files");
      cancelled(signal);
      await mkdir(dirname(target), { recursive: true });
      const acf = await readFile(oldAcf, "utf8");
      const sourceIdentity = await identity(from, true);
      const acfIdentity = await identity(oldAcf, false);
      if (!sourceIdentity || !acfIdentity)
        throw new SafeError("The Steam move source disappeared");
      await this.store.saveInstall({ ...record, movingTo: target });
      let sourceStamp: string | undefined;
      try {
        await this.renameFolder(from, target);
      } catch (e: any) {
        if (e?.code !== "EXDEV") throw e;
        sourceStamp = await this.copy(id, from, target, signal, progress);
        if ((await tally(from)).stamp.toString() !== sourceStamp)
          throw new SafeError("The Steam move source changed while copying");
      }
      // The new folder is complete: from here on the move finishes, never undoes.
      await atomicFile(newAcf, acf);
      const moved: Install = { ...record, installDir: target };
      delete moved.movingTo;
      if (sourceStamp !== undefined) {
        const targetIdentity = await identity(target, true);
        if (!targetIdentity)
          throw new SafeError("The Steam move copy disappeared");
        moved.moveCleanup = {
          from,
          sourceIdentity,
          sourceStamp,
          targetIdentity,
          acfIdentity,
        };
      }
      await this.store.saveInstall(moved);
      if (!moved.moveCleanup) await unlink(oldAcf).catch(() => {});
      const finished = moved.moveCleanup
        ? await this.finishCopy(moved)
        : moved;
      progress(1, "Moved");
      return finished;
    } catch (e) {
      const record = (await this.store.installs())[id];
      if (record?.movingTo === target && record.installDir !== target) {
        // A copy failed late: the old folder stays the install and our copy goes.
        if (await exists(record.installDir)) await this.dropCopy(record);
        // A rename that reached the target keeps movingTo, so the next request completes it.
        else if (!(await exists(target))) {
          const kept: Install = { ...record };
          delete kept.movingTo;
          await this.store.saveInstall(kept);
        }
      }
      throw e;
    } finally {
      await unlock();
    }
  }

  /** Finishes only the original copy recorded at publication. */
  private async finishCopy(record: Install): Promise<Install> {
    const cleanup = record.moveCleanup!;
    const target = libraryFolder(record.installDir);
    const from = libraryFolder(cleanup.from);
    const oldAcf = acfOf(from, record.appId);
    const newAcf = acfOf(target, record.appId);
    if (
      oldAcf === newAcf ||
      target.startsWith(from + "/") ||
      from.startsWith(target + "/") ||
      !/^\d+:\d+$/.test(cleanup.sourceIdentity)
    )
      throw new SafeError("The Steam move cleanup paths are invalid");
    if (await this.isSteamRunning())
      throw new SafeError("Close Steam before moving this MyGS installation");
    await noSymlinks(target);
    await noSymlinks(from);
    const retired = join(
      dirname(from),
      `.mygs-retired-${record.appId}-${cleanup.sourceIdentity.replace(":", "-")}`,
    );
    const source = await identity(from, true);
    const stashed = await identity(retired, true);
    const manifest = await identity(oldAcf, false);
    if (
      (await identity(target, true)) !== cleanup.targetIdentity ||
      !(await identity(newAcf, false)) ||
      (source &&
        (stashed ||
          source !== cleanup.sourceIdentity ||
          (await tally(from)).stamp.toString() !== cleanup.sourceStamp)) ||
      (stashed && stashed !== cleanup.sourceIdentity) ||
      (manifest &&
        (manifest !== cleanup.acfIdentity ||
          !(await readFile(oldAcf)).equals(await readFile(newAcf))))
    )
      throw new SafeError("The Steam move changed; the old files were kept");

    if (manifest) {
      await unlink(oldAcf);
      await syncFolder(dirname(oldAcf));
    }
    if (source) {
      await rename(from, retired);
      await syncFolder(dirname(from));
    }
    if (source || stashed) {
      await rm(retired, { recursive: true });
      await syncFolder(dirname(from));
    }
    await unlink(join(target, MARK)).catch(() => {});
    const finished = { ...record };
    delete finished.moveCleanup;
    await this.store.saveInstall(finished);
    return finished;
  }

  /** A move stopped after its folder reached `movingTo`: finish the record and the ACF. */
  private async resume(record: Install): Promise<Install> {
    const target = libraryFolder(record.movingTo);
    await noSymlinks(target);
    if (await exists(record.installDir)) {
      // The old folder is still live and may have gained files since the copy stopped.
      await rm(copyFolder(target, record.appId), {
        recursive: true,
        force: true,
      });
      if (await exists(target)) return this.dropCopy(record);
      const kept = { ...record };
      delete kept.movingTo;
      await this.store.saveInstall(kept);
      return kept;
    }
    // The target appears only by the final rename of a complete, flushed folder.
    if (!(await exists(target))) return record;
    const [oldAcf, newAcf] = [
      acfOf(record.installDir, record.appId),
      acfOf(target, record.appId),
    ];
    if (!(await exists(newAcf)) && (await exists(oldAcf)))
      await atomicFile(newAcf, await readFile(oldAcf, "utf8"));
    await unlink(oldAcf).catch(() => {});
    const moved: Install = { ...record, installDir: target };
    delete moved.movingTo;
    await this.store.saveInstall(moved);
    await unlink(join(target, MARK)).catch(() => {});
    return moved;
  }

  /** Clears `movingTo`, removing the target only when our mark says it is our copy of this install. */
  private async dropCopy(record: Install): Promise<Install> {
    const target = record.movingTo!;
    const mark = await readFile(join(target, MARK), "utf8").catch(() => "");
    // Without our mark the target is someone else's folder (Steam may install there).
    if (mark === record.installDir) {
      const [oldAcf, newAcf] = [
        acfOf(record.installDir, record.appId),
        acfOf(target, record.appId),
      ];
      const ours = await readFile(oldAcf, "utf8").catch(() => null);
      if (
        ours !== null &&
        (await readFile(newAcf, "utf8").catch(() => null)) === ours
      )
        await unlink(newAcf).catch(() => {});
      await rm(target, { recursive: true, force: true });
    }
    const kept: Install = { ...record };
    delete kept.movingTo;
    await this.store.saveInstall(kept);
    return kept;
  }

  /** Copies into a hidden folder beside `target`, then renames it into place. */
  private async copy(
    id: string,
    from: string,
    target: string,
    signal: AbortSignal,
    progress: ReportProgress,
  ) {
    const temporary = copyFolder(target, id);
    await rm(temporary, { recursive: true, force: true });
    const { bytes: total, stamp } = await tally(from);
    let done = 0;
    const walk = async (source: string, destination: string) => {
      await mkdir(destination);
      await chmod(destination, (await lstat(source)).mode & 0o7777);
      for (const entry of await readdir(source, { withFileTypes: true })) {
        cancelled(signal);
        const [a, b] = [join(source, entry.name), join(destination, entry.name)];
        if (entry.isDirectory()) await walk(a, b);
        else if (entry.isSymbolicLink()) await symlink(await readlink(a), b);
        else if (entry.isFile()) {
          await copyFile(a, b, signal);
          const meta = await lstat(a);
          await chmod(b, meta.mode & 0o7777);
          done += meta.size;
          progress(total ? done / total : 1, "Moving files", {
            downloaded_bytes: done,
            total_bytes: total,
          });
        }
      }
      await syncFolder(destination);
    };
    try {
      await walk(from, temporary);
      await atomicFile(join(temporary, MARK), from);
      cancelled(signal);
      await rename(temporary, target);
      // Durable before the caller removes the source on its own filesystem.
      await syncFolder(dirname(target));
      return stamp.toString();
    } catch (e) {
      await rm(temporary, { recursive: true, force: true });
      throw e;
    }
  }
}
