import { expect, test } from "bun:test";
import { mkdtemp, mkdir, writeFile, symlink, rm } from "node:fs/promises";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { detectPlayingAccount } from "../src/identity";
const steamId = "76561197960265851";
async function processFixture(
  root: string,
  pid: string,
  name: string,
  args: string[],
) {
  const path = join(root, "proc", pid);
  await mkdir(path, { recursive: true });
  await symlink("/fixture/bin/" + name, join(path, "exe"));
  const fields = Array(40).fill("0");
  fields[0] = "S";
  fields[1] = "1";
  fields[19] = "100";
  await writeFile(join(path, "stat"), `${pid} (${name}) ` + fields.join(" "));
  await writeFile(join(path, "cmdline"), args.join("\0") + "\0");
}
async function fixture() {
  const root = await mkdtemp(join(tmpdir(), "mygs-steam-identity-"));
  await mkdir(join(root, ".steam"));
  await mkdir(join(root, "proc"));
  await writeFile(
    join(root, ".steam/registry.vdf"),
    '"Registry" { "HKCU" { "Software" { "Valve" { "Steam" { "ActiveProcess" { "pid" "101" "ActiveUser" "123" } } } } } }',
  );
  return root;
}
test("playing account requires registry identity corroborated by two live same-user processes", async () => {
  const root = await fixture();
  try {
    await processFixture(root, "101", "steam", ["steam"]);
    await processFixture(root, "102", "steamwebhelper", [
      "steamwebhelper",
      "-steampid=101",
      "-steamid=" + steamId,
    ]);
    expect(
      await detectPlayingAccount({ home: root, procRoot: join(root, "proc") }),
    ).toEqual({ verified: true, steam_id: steamId, display_name: null });
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
test("cached registry, mismatched UI user, mismatched UID and fake Steam executable stay unknown", async () => {
  const root = await fixture();
  try {
    const options = { home: root, procRoot: join(root, "proc") };
    expect(await detectPlayingAccount(options)).toBe(null);
    await processFixture(root, "101", "steam", ["steam"]);
    await processFixture(root, "102", "steamwebhelper", [
      "steamwebhelper",
      "-steampid=101",
      "-steamid=76561197960265852",
    ]);
    expect(await detectPlayingAccount(options)).toBe(null);
    await writeFile(
      join(root, "proc/102/cmdline"),
      ["steamwebhelper", "-steampid=101", "-steamid=" + steamId].join("\0"),
    );
    expect(
      await detectPlayingAccount({
        ...options,
        uid: (process.getuid?.() || 0) + 1,
      }),
    ).toBe(null);
    await rm(join(root, "proc/101/exe"));
    await symlink("/fixture/mygs-steam-helper", join(root, "proc/101/exe"));
    expect(await detectPlayingAccount(options)).toBe(null);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
