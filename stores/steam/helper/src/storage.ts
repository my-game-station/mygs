// SPDX-License-Identifier: MIT
import {
  chmod,
  lstat,
  mkdir,
  open,
  readFile,
  rename,
  rm,
  stat,
} from "node:fs/promises";
import { dirname, isAbsolute, join, relative, resolve, sep } from "node:path";
import { createHash, randomUUID } from "node:crypto";
import { constants } from "node:fs";
import { SafeError } from "./errors";
import { assertContentMutationSafe } from "./writer-fence";
export { SafeError } from "./errors";
import {
  UnreadableSession,
  SecretService,
  credentialProfile,
  newCredentialId,
  protectedMetadata,
  readSessionMetadata,
  type CredentialVault,
} from "./credentials";
export type Platform = "linux" | "windows";
export interface Session {
  refreshToken: string;
  steamId: string;
  accountName: string;
}
export interface Depot {
  appId: string;
  depotId: string;
  manifestId: string;
  size: number;
}
export interface Install {
  shared?: true;
  usedBy?: string[];
  recordVersion?: 1;
  language?: string;
  appId: string;
  installDir: string;
  platform: Platform;
  version: string;
  files: { path: string; sha1: string }[];
  depots: Depot[];
  manifestHash?: string;
  pending?: boolean;
  requiredPrerequisites?: string[];
  uninstalling?: boolean;
  externalChange?: boolean;
  launchInfo?: Record<string, any>;
  /** The Steam app's own copy, updated by MyGS but never recorded as MyGS's. */
  steamApp?: true;
  /** The folder a move is taking this install to. */
  movingTo?: string;
  /** A published cross-disk move whose original copy still needs cleanup. */
  moveCleanup?: {
    from: string;
    sourceIdentity: string;
    sourceStamp: string;
    targetIdentity: string;
    acfIdentity: string;
  };
}
export function libraryRoot(installDir: string) {
  return dirname(dirname(dirname(installDir)));
}
export function sharedInstallKey(app: string, library: string) {
  const scope = createHash("sha256").update(library).digest("hex");
  return `shared-${app}-${scope}`;
}
function installKey(record: Install) {
  return record.shared
    ? sharedInstallKey(record.appId, libraryRoot(record.installDir))
    : record.appId;
}
export async function exists(path: string) {
  try {
    await lstat(path);
    return true;
  } catch (e: any) {
    if (e.code === "ENOENT") return false;
    throw e;
  }
}
export async function noSymlinks(path: string) {
  const full = resolve(path);
  let cursor: string = sep;
  for (const part of full.split(sep).filter(Boolean)) {
    cursor = join(cursor, part);
    try {
      if ((await lstat(cursor)).isSymbolicLink())
        throw new SafeError(
          "Symbolic links are not allowed in installation paths",
        );
    } catch (e: any) {
      if (e.code !== "ENOENT") throw e;
    }
  }
}
export async function safePath(base: string, file: string) {
  if (
    !file ||
    file.includes("\0") ||
    file.includes("\\") ||
    isAbsolute(file) ||
    /^[a-z]:/i.test(file) ||
    file.split("/").some((p) => p === ".." || p === "." || !p)
  )
    throw new SafeError("Unsafe depot path");
  const target = resolve(base, file),
    rel = relative(resolve(base), target);
  if (!rel || rel.startsWith(".." + sep) || isAbsolute(rel))
    throw new SafeError("Unsafe depot path");
  await noSymlinks(target);
  return target;
}
export async function atomicJson(path: string, value: unknown) {
  await atomicFile(path, JSON.stringify(value));
}
export async function atomicFile(path: string, value: string) {
  await noSymlinks(path);
  await mkdir(dirname(path), { recursive: true, mode: 0o700 });
  const temp = path + "." + randomUUID() + ".tmp";
  const file = await open(temp, "wx", 0o600);
  try {
    await file.writeFile(value);
    await file.sync();
  } finally {
    await file.close();
  }
  try {
    await rename(temp, path);
    const directory = await open(dirname(path), "r");
    try {
      await directory.sync();
    } finally {
      await directory.close();
    }
  } catch (e) {
    await rm(temp, { force: true });
    throw e;
  }
}
export class StateStore {
  private constructor(
    readonly root: string,
    private vault: CredentialVault,
  ) {}
  static async open(
    root: string,
    vault: CredentialVault = new SecretService(),
  ) {
    if (!root || !isAbsolute(root) || resolve(root) === sep)
      throw new SafeError(
        "MYGS_STEAM_ROOT must be an absolute private directory",
      );
    await noSymlinks(root);
    await mkdir(root, { recursive: true, mode: 0o700 });
    const s = await stat(root);
    if (s.uid !== process.getuid?.())
      throw new SafeError(
        "Steam state directory must belong to the current user",
      );
    await chmod(root, 0o700);
    return new StateStore(root, vault);
  }
  async read<T>(name: string, fallback: T): Promise<T> {
    const path = join(this.root, name);
    await noSymlinks(path);
    try {
      return JSON.parse(await readFile(path, "utf8"));
    } catch (e: any) {
      if (e.code === "ENOENT") return fallback;
      throw new SafeError("Steam state is invalid");
    }
  }
  save(name: string, value: unknown) {
    return atomicJson(join(this.root, name), value);
  }
  private async sessionValue() {
    let file;
    try {
      await noSymlinks(join(this.root, "session.json"));
      file = await open(
        join(this.root, "session.json"),
        constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK,
      );
    } catch (error: any) {
      if (error.code === "ENOENT") return null;
      throw new SafeError("Steam account state is invalid");
    }
    try {
      const meta = await file.stat();
      if (
        !meta.isFile() ||
        meta.uid !== process.getuid?.() ||
        (meta.mode & 0o077) !== 0 ||
        meta.size > 65536
      )
        throw new UnreadableSession(
          "Steam account state must be private and owned by this user",
        );
      const bytes = await file.readFile();
      if (bytes.length > 65536)
        throw new UnreadableSession("Steam account state is too large");
      try {
        return JSON.parse(bytes.toString("utf8"));
      } catch {
        throw new UnreadableSession("Steam account state is invalid");
      }
    } finally {
      await file.close();
    }
  }
  async sessionMetadata() {
    return readSessionMetadata(await this.sessionValue());
  }
  private sessionWriting: Promise<void> = Promise.resolve();
  private sessionOperation<T>(operation: () => Promise<T>): Promise<T> {
    const next = this.sessionWriting.then(async () => {
      const unlock = await this.lock("credential-session");
      try {
        return await operation();
      } finally {
        await unlock();
      }
    });
    this.sessionWriting = next.then(
      () => {},
      () => {},
    );
    return next;
  }
  loadSession(): Promise<Session | null> {
    return this.sessionOperation(async () => {
      const m = await this.sessionMetadata();
      if (!m) return null;
      return {
        steamId: m.steamId,
        accountName: m.accountName,
        refreshToken: await this.vault.get(
          credentialProfile(this.root),
          m.steamId,
          m.credentialRef,
        ),
      };
    });
  }
  saveSession(session: Session) {
    return this.sessionOperation(async () => {
      const prior = await this.sessionMetadata();
      const id =
        prior?.steamId === session.steamId
          ? prior.credentialRef
          : newCredentialId();
      const metadata = protectedMetadata(session, id);
      await this.vault.put(
        credentialProfile(this.root),
        session.steamId,
        id,
        session.refreshToken,
      );
      await this.save("session.json", metadata);
    });
  }
  clearSession() {
    return this.sessionOperation(async () => {
      const profile = credentialProfile(this.root);
      try {
        const m = await this.sessionMetadata();
        if (m) await this.vault.remove(profile, m.steamId, m.credentialRef);
      } catch (error) {
        if (!(error instanceof UnreadableSession)) throw error;
        // The file names no item: every one of this profile goes before the file does.
        await this.vault.removeProfile(profile);
      }
      await noSymlinks(join(this.root, "session.json"));
      await rm(join(this.root, "session.json"), { force: true });
      await rm(join(this.root, "library.json"), { force: true });
    });
  }
  async installs() {
    return this.read<Record<string, Install>>("installs.json", {});
  }
  saveInstall(install: Install) {
    return this.mutateInstall(installKey(install), install);
  }
  deleteInstall(key: string) {
    return this.mutateInstall(key);
  }
  private mutateInstall(key: string, install?: Install) {
    // Launch and background jobs can use different helper processes.
    return this.withLock("installs-write", async () => {
      const records = await this.installs();
      if (install) records[key] = install;
      else delete records[key];
      await this.save("installs.json", records);
    });
  }
  private scopedWrites = new Map<string, Promise<void>>();
  withLock<T>(name: string, operation: () => Promise<T>): Promise<T> {
    const previous = this.scopedWrites.get(name) ?? Promise.resolve();
    const next = previous.then(async () => {
      const deadline = Date.now() + 2000;
      let release: (() => Promise<void>) | undefined;
      while (!release) {
        try {
          release = await this.lock(name);
        } catch (e) {
          if (
            !(e instanceof SafeError) ||
            e.code !== "state_busy" ||
            Date.now() >= deadline
          )
            throw e;
          await new Promise((r) => setTimeout(r, 5));
        }
      }
      try {
        return await operation();
      } finally {
        await release();
      }
    });
    this.scopedWrites.set(
      name,
      next.then(
        () => {},
        () => {},
      ),
    );
    return next;
  }
  async lock(name: string) {
    const path = join(this.root, name + ".lock");
    await noSymlinks(path);
    const handle = await open(path, "a", 0o600);
    await handle.close();
    // Linux advisory locks are released by the kernel when the pipe holder exits,
    // including after a helper crash. PID files cannot provide this guarantee.
    const child = Bun.spawn(
      ["flock", "--nonblock", "--conflict-exit-code", "73", path, "cat"],
      { stdin: "pipe", stdout: "pipe", stderr: "ignore" },
    );
    child.stdin.write("locked\n");
    child.stdin.flush();
    const reader = child.stdout.getReader();
    const first = await reader.read();
    reader.releaseLock();
    if (first.done) {
      await child.exited;
      throw new SafeError(
        "This installation is in use. Close its game or finish the other Steam operation before changing its files",
        "state_busy",
      );
    }
    const app = /^app-(\d+)$/.exec(name)?.[1];
    if (app) {
      try {
        await assertContentMutationSafe(this.root, app);
      } catch (error) {
        child.stdin.end();
        await child.exited;
        throw error;
      }
    }
    return async () => {
      child.stdin.end();
      await child.exited;
    };
  }
}
