// SPDX-License-Identifier: MIT
// Check only while the caller holds this AppID's exclusive kernel content lock.
import { open } from "node:fs/promises";
import { constants } from "node:fs";
import { join } from "node:path";
import { SafeError } from "./errors";
export async function assertContentMutationSafe(root: string, app: string) {
  let file;
  try {
    file = await open(
      join(root, "core-session-writers.json"),
      constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK,
    );
  } catch (error: any) {
    if (error.code === "ENOENT") return;
    throw new SafeError(
      "Steam cleanup needs review before modifying game files",
      "steam_cleanup_required",
    );
  }
  try {
    const meta = await file.stat();
    if (
      !meta.isFile() ||
      meta.uid !== process.getuid?.() ||
      (meta.mode & 0o077) !== 0 ||
      meta.size > 16384
    )
      throw Error();
    const data = Buffer.alloc(16385);
    let size = 0;
    while (size < data.length) {
      const next = await file.read(data, size, data.length - size, null);
      if (!next.bytesRead) break;
      size += next.bytesRead;
    }
    if (size > 16384) throw Error();
    const value = JSON.parse(data.subarray(0, size).toString("utf8"));
    if (
      Object.keys(value ?? {}).some(
        (key) =>
          !["version", "app", "survivors", "boot", "recoverable"].includes(key),
      ) ||
      value?.version !== 1 ||
      typeof value.app !== "string" ||
      !/^\d{1,10}$/.test(value.app) ||
      Number(value.app) < 1 ||
      Number(value.app) > 0xffffffff ||
      typeof value.boot !== "string" ||
      !/^[a-fA-F0-9]{8}-[a-fA-F0-9]{4}-[a-fA-F0-9]{4}-[a-fA-F0-9]{4}-[a-fA-F0-9]{12}$/.test(
        value.boot,
      ) ||
      typeof value.recoverable !== "boolean" ||
      !Array.isArray(value.survivors) ||
      value.survivors.length > 128 ||
      !value.survivors.every(
        (item: any) =>
          Number.isSafeInteger(item.pid) &&
          item.pid > 1 &&
          Number.isSafeInteger(item.birth) &&
          item.birth > 0,
      )
    )
      throw Error();
    // An unknown writer set blocks every app. A known different active title
    // keeps the agreed unrelated-download behavior; its own AppID remains fenced.
    if (!value.recoverable || !value.survivors.length || value.app === app)
      throw Error();
  } catch {
    throw new SafeError(
      "Steam cleanup needs review before modifying game files",
      "steam_cleanup_required",
    );
  } finally {
    await file.close();
  }
}
