import { expect, test } from "bun:test";
import { mkdtemp, realpath } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { isLaunchLink, toGame } from "../src/metadata";

const link = "steam2ea://launchgame/1225570?platform=steam&theme=un2";

async function installed(platform = "windows") {
  const root = await realpath(await mkdtemp(join(tmpdir(), "mygs-link-")));
  return {
    appId: "1225570",
    installDir: root,
    platform,
    version: "1",
    files: [],
    depots: [],
    requiredPrerequisites: ["installScript.vdf", "EAappInstaller_installScript.vdf"],
  } as any;
}

const info = (executable: string) =>
  ({ common: { name: "Unravel Two" }, config: { launch: { "0": { executable } } } }) as any;

test("a steam2ea launch entry makes an EA game ready with the link as its launch", async () => {
  const record = await installed();
  const game = toGame("1225570", info(link), record);
  expect(game.launch_readiness).toBe("ready");
  expect(game.required_prerequisites).toEqual([]);
  expect(game.launch).toEqual({
    executable: link,
    args: [],
    cwd: record.installDir,
    env: { SteamAppId: "1225570", SteamGameId: "1225570" },
  });
  expect(game.executable).toBeUndefined();
  expect(game.install_scripts).toEqual([
    "installScript.vdf",
    "EAappInstaller_installScript.vdf",
  ]);
});

test("a missing program still needs a launch configuration", async () => {
  const game = toGame("1225570", info("Game.exe"), await installed());
  expect(game.launch).toBeUndefined();
  expect(game.launch_readiness).toBe("requires_prerequisites");
  expect(game.required_prerequisites).toContain("launch_configuration");
});

test("a link is refused for a bad scheme, whitespace or a Linux game", async () => {
  for (const bad of [
    "file:///etc/passwd",
    "steam://run/1",
    "c://x",
    "steam2ea://launch game/1",
    "steam2ea://x\u0007",
    "://x",
  ]) {
    expect(isLaunchLink(bad)).toBe(false);
    const game = toGame("1225570", info(bad), await installed());
    expect(game.launch).toBeUndefined();
    expect(game.required_prerequisites).toContain("launch_configuration");
  }
  expect(isLaunchLink("LINK2EA://launchgame/1")).toBe(true);
  const linux = toGame("1225570", info(link), await installed("linux"));
  expect(linux.launch).toBeUndefined();
});
