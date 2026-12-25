// SPDX-License-Identifier: MIT
// At-rest protection, not a sandbox against arbitrary same-UID code.
import { createHash, randomBytes } from "node:crypto";
import { resolve } from "node:path";
import { SafeError } from "./errors";
import type { Session } from "./storage";
export interface SessionMetadata {
  version: 2;
  steamId: string;
  accountName: string;
  credentialRef: string;
}
export interface CredentialVault {
  get(profile: string, account: string, id: string): Promise<string>;
  put(
    profile: string,
    account: string,
    id: string,
    token: string,
  ): Promise<void>;
  remove(profile: string, account: string, id: string): Promise<void>;
  /** Every item of the profile, for a sign-out that knows no account. */
  removeProfile(profile: string): Promise<void>;
}
/** The session file is there and was read, but is no session of this version. */
export class UnreadableSession extends SafeError {}
const message =
  "Unlock the desktop keyring, then retry Steam. MyGS requires the Secret Service and /usr/bin/secret-tool";
const unavailable = () =>
  new SafeError(message, "credential_store_unavailable");
const validToken = (t: unknown): t is string =>
  typeof t === "string" &&
  t.length > 0 &&
  t.length <= 32768 &&
  !/[\x00-\x1f\x7f]/.test(t);
export function readSessionMetadata(v: any): SessionMetadata | null {
  if (v == null) return null;
  if (v.version !== 2)
    throw new UnreadableSession("Steam session format is unsupported");
  if (
    typeof v.steamId !== "string" ||
    !/^\d{17}$/.test(v.steamId) ||
    typeof v.accountName !== "string" ||
    !v.accountName ||
    v.accountName.length > 256
  )
    throw new UnreadableSession("Steam account state is invalid");
  if (
    typeof v.credentialRef !== "string" ||
    !/^[a-f0-9]{64}$/.test(v.credentialRef)
  )
    throw new UnreadableSession("Steam credential reference is invalid");
  return {
    version: 2,
    steamId: v.steamId,
    accountName: v.accountName,
    credentialRef: v.credentialRef,
  };
}
export const credentialProfile = (root: string) =>
  createHash("sha256").update(resolve(root)).digest("hex");
export const newCredentialId = () => randomBytes(32).toString("hex");
export function protectedMetadata(s: Session, id: string): SessionMetadata {
  if (!validToken(s.refreshToken))
    throw new SafeError("Steam account state is invalid");
  const m = {
    version: 2 as const,
    steamId: s.steamId,
    accountName: s.accountName,
    credentialRef: id,
  };
  readSessionMetadata(m);
  return m;
}
type ToolRunner = (args: string[], input?: string) => Promise<string>;
async function runTool(args: string[], input?: string): Promise<string> {
  let child: ReturnType<typeof Bun.spawn>;
  try {
    child = Bun.spawn(["/usr/bin/secret-tool", ...args], {
      stdin: "pipe",
      stdout: "pipe",
      stderr: "ignore",
    });
  } catch {
    throw unavailable();
  }
  let timer: ReturnType<typeof setTimeout> | undefined;
  const job = async () => {
    if (
      typeof child.stdin === "number" ||
      !child.stdin ||
      typeof child.stdout === "number" ||
      !child.stdout
    )
      throw unavailable();
    if (input !== undefined) {
      child.stdin.write(input + "\n");
      await child.stdin.flush();
    }
    child.stdin.end();
    const reader = child.stdout.getReader();
    const chunks: Uint8Array[] = [];
    let length = 0;
    try {
      while (true) {
        const next = await reader.read();
        if (next.done) break;
        length += next.value.length;
        if (length > 65536) throw unavailable();
        chunks.push(next.value);
      }
    } finally {
      reader.releaseLock();
    }
    if ((await child.exited) !== 0) throw unavailable();
    return Buffer.concat(chunks).toString("utf8");
  };
  try {
    return await Promise.race([
      job(),
      new Promise<never>((_, reject) => {
        timer = setTimeout(() => {
          child.kill();
          reject(unavailable());
        }, 10000);
      }),
    ]);
  } catch {
    child.kill();
    throw unavailable();
  } finally {
    clearTimeout(timer);
  }
}
const APPLICATION = "app.mygs.steam";
export class SecretService implements CredentialVault {
  constructor(private run: ToolRunner = runTool) {}
  private attrs(p: string, a: string, id: string) {
    return [
      "application",
      APPLICATION,
      "profile",
      p,
      "account",
      a,
      "credential_id",
      id,
    ];
  }
  private secrets(output: string) {
    return output
      .split("\n")
      .filter((l) => l.startsWith("secret = "))
      .map((l) => l.slice(9));
  }
  async get(p: string, a: string, id: string) {
    const values = this.secrets(
      await this.run(["search", ...this.attrs(p, a, id)]),
    );
    if (values.length !== 1 || !validToken(values[0])) throw unavailable();
    return values[0];
  }
  async put(p: string, a: string, id: string, token: string) {
    if (!validToken(token))
      throw new SafeError("Steam account state is invalid");
    await this.run(
      ["store", "--label=MyGS Steam account", ...this.attrs(p, a, id)],
      token,
    );
    const stored = this.secrets(
      await this.run(["search", ...this.attrs(p, a, id)]),
    );
    if (stored.length !== 1 || stored[0] !== token) throw unavailable();
  }
  async remove(p: string, a: string, id: string) {
    await this.run(["clear", ...this.attrs(p, a, id)]);
  }
  async removeProfile(p: string) {
    const attrs = ["application", APPLICATION, "profile", p];
    const there = async () =>
      (await this.run(["search", ...attrs])).trim() !== "";
    // secret-tool also fails when nothing matches, so it is asked first; and asked again,
    // because a locked item stays.
    if (!(await there())) return;
    await this.run(["clear", ...attrs]);
    if (await there()) throw unavailable();
  }
}
