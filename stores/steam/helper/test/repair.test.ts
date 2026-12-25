import { afterEach, expect, test } from "bun:test";
import { mkdtemp, readFile, rm, unlink } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createHash } from "node:crypto";
import { StateStore } from "./state-fixture";
import { Installer } from "../src/installer";
import { exists } from "../src/storage";

const roots: string[] = [];
afterEach(async () => {
  await Promise.all(
    roots.splice(0).map((root) => rm(root, { recursive: true, force: true })),
  );
});
const hash = (data: string) => createHash("sha1").update(data).digest("hex");
const info = {
  common: { name: "Fixture", type: "Game", oslist: "linux" },
  config: { installdir: "Fixture" },
  depots: {
    "10": {
      config: { oslist: "linux", osarch: "64" },
      manifests: { public: { gid: "100", size: "10" } },
    },
    branches: { public: { buildid: "42" } },
  },
};
const file = (filename: string, text: string) => ({
  filename,
  size: String(text.length),
  sha_content: hash(text),
  chunks: [{ sha: hash(text), offset: "0", cb_original: text.length }],
});

// Verify re-checks the files MyGS recorded; Repair restores every file of the recorded
// depots, also one the record lost, without updating the build.
test("repair restores every file of the recorded depots, verify only the recorded ones", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-steam-repair-"));
  roots.push(root);
  const store = await StateStore.open(join(root, "private"));
  const path = join(root, "library", "steamapps", "common", "Fixture");
  const chunks: Record<string, string> = {
    [hash("hello")]: "hello",
    [hash("world")]: "world",
  };
  let downloads = 0;
  const source: any = {
    appInfo: async () => info,
    manifest: async () => ({
      files: [file("bin/game", "hello"), file("data/pak", "world")],
    }),
    chunk: async (_a: string, _d: string, sha: string) => {
      downloads++;
      return Buffer.from(chunks[sha]);
    },
    owned: async () => ["1"],
    steamId: () => "7656",
  };
  const installer = new Installer(store, source, async () => false);
  const signal = new AbortController().signal;
  await installer.install("1", path, "linux", signal, () => {});
  expect(downloads).toBe(2);
  const record = (await store.installs())["1"];
  await store.saveInstall({
    ...record,
    files: record.files.filter((f) => f.path === "bin/game"),
  });
  await unlink(join(path, "bin/game"));
  await unlink(join(path, "data/pak"));
  // A newer build is out: neither check updates the game.
  info.depots.branches.public.buildid = "43";
  await installer.install("1", path, "linux", signal, () => {}, "verify");
  expect(downloads).toBe(3);
  expect(await exists(join(path, "data/pak"))).toBe(false);
  await installer.install("1", path, "linux", signal, () => {}, "repair");
  expect(downloads).toBe(4);
  expect(await readFile(join(path, "data/pak"), "utf8")).toBe("world");
  const repaired = (await store.installs())["1"];
  expect(repaired.files.map((f) => f.path).sort()).toEqual([
    "bin/game",
    "data/pak",
  ]);
  expect(repaired.version).toBe("42");
});
