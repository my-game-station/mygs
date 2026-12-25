// SPDX-License-Identifier: MIT
import { readFile, readlink, readdir, stat } from "node:fs/promises";
import { homedir } from "node:os";
import { basename, join } from "node:path";
export interface PlayingAccount {
  verified: true;
  steam_id: string;
  display_name: string | null;
}
interface ActiveProcess {
  pid: string;
  account: string;
}
// Inspect only ActiveProcess values. Login history, remembered credentials and
// account recency are neither parsed nor used as evidence of a current identity.
function activeProcess(text: string): ActiveProcess | null {
  const tokens = text.match(/"(?:\\.|[^"\\])*"|[{}]/g) || [],
    stack: string[] = [];
  let result: ActiveProcess | null = null,
    seen = false,
    pid = "",
    account = "";
  const decode = (token: string) =>
    token.slice(1, -1).replace(/\\(["\\])/g, "$1");
  for (let i = 0; i < tokens.length; ) {
    const token = tokens[i++];
    if (token === "}") {
      if (stack.at(-1) === "activeprocess") {
        if (!/^\d+$/.test(pid) || !/^\d+$/.test(account)) return null;
        result = { pid, account };
      }
      if (!stack.pop()) return null;
      continue;
    }
    if (token === "{" || !token.startsWith('"')) return null;
    const key = decode(token).toLowerCase(),
      value = tokens[i++];
    if (value === "{") {
      stack.push(key);
      if (key === "activeprocess") {
        if (
          seen ||
          ![
            "registry/hkcu/software/valve/steam/activeprocess",
            "hkcu/software/valve/steam/activeprocess",
          ].includes(stack.join("/"))
        )
          return null;
        seen = true;
      }
      continue;
    }
    if (!value?.startsWith('"')) return null;
    if (stack.at(-1) === "activeprocess") {
      const data = decode(value);
      if (key === "pid") {
        if (pid) return null;
        pid = data;
      }
      if (key === "activeuser") {
        if (account) return null;
        account = data;
      }
    }
  }
  return stack.length ? null : result;
}
async function processInfo(root: string, pid: string, uid: number) {
  const path = join(root, pid),
    owner = await stat(path);
  if (owner.uid !== uid) return null;
  const executable = basename(await readlink(join(path, "exe")));
  if (!["steam", "steamwebhelper"].includes(executable)) return null;
  const first = await readFile(join(path, "stat"), "utf8");
  const state = first.slice(first.lastIndexOf(")") + 2).split(" ");
  if (["Z", "X"].includes(state[0]) || !state[19]) return null;
  const args = (await readFile(join(path, "cmdline"), "utf8"))
    .split("\0")
    .filter(Boolean);
  const second = await readFile(join(path, "stat"), "utf8");
  const current = second.slice(second.lastIndexOf(")") + 2).split(" ");
  if (
    state[19] !== current[19] ||
    ["Z", "X"].includes(current[0]) ||
    basename(await readlink(join(path, "exe"))) !== executable
  )
    return null;
  return { executable, args, start: state[19] };
}
export async function detectPlayingAccount(
  options: { home?: string; procRoot?: string; uid?: number } = {},
): Promise<PlayingAccount | null> {
  const home = options.home || homedir(),
    proc = options.procRoot || "/proc",
    uid = options.uid ?? process.getuid?.();
  if (uid === undefined) return null;
  const candidates = [
    join(home, ".steam/registry.vdf"),
    join(home, ".local/share/Steam/registry.vdf"),
    join(home, ".var/app/com.valvesoftware.Steam/.steam/registry.vdf"),
    join(
      home,
      ".var/app/com.valvesoftware.Steam/.local/share/Steam/registry.vdf",
    ),
  ];
  let observed: string | null = null;
  for (const registry of candidates) {
    try {
      const metadata = await stat(registry);
      if (metadata.uid !== uid || metadata.size > 1024 * 1024) continue;
      const active = activeProcess(await readFile(registry, "utf8"));
      if (!active || Number(active.pid) < 1 || Number(active.pid) > 0x7fffffff)
        continue;
      const account = BigInt(active.account);
      if (account < 1n || account > 0xffffffffn) continue;
      const id = String(76561197960265728n + account);
      const steam = await processInfo(proc, active.pid, uid);
      if (steam?.executable !== "steam") continue;
      let corroborated = false;
      for (const pid of await readdir(proc)) {
        if (!/^\d+$/.test(pid)) continue;
        try {
          const ui = await processInfo(proc, pid, uid);
          if (
            ui?.executable === "steamwebhelper" &&
            ui.args.includes("-steampid=" + active.pid) &&
            ui.args.includes("-steamid=" + id)
          ) {
            corroborated = true;
            break;
          }
        } catch {}
      }
      if (!corroborated) continue;
      const still = await processInfo(proc, active.pid, uid),
        current = activeProcess(await readFile(registry, "utf8"));
      if (
        still?.start !== steam.start ||
        current?.pid !== active.pid ||
        current.account !== active.account
      )
        continue;
      if (observed && observed !== id) return null;
      observed = id;
    } catch {}
  }
  return observed
    ? { verified: true, steam_id: observed, display_name: null }
    : null;
}
