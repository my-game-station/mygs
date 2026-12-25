import { expect, test } from "bun:test";
import { mkdtemp, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { StateStore } from "../src/storage";
import { SecretService, credentialProfile } from "../src/credentials";
import { MemoryVault } from "./state-fixture";
const session = {
  refreshToken: "CANARY_LONG_LIVED_TOKEN",
  steamId: "76561197960265729",
  accountName: "fixture",
};
test("a session keeps no token in files", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-vault-"));
  try {
    const vault = new MemoryVault();
    const store = await StateStore.open(root, vault);
    await store.saveSession(session);
    expect(await store.loadSession()).toEqual(session);
    expect(await readFile(join(root, "session.json"), "utf8")).not.toContain(
      session.refreshToken,
    );
    expect((await store.sessionMetadata())?.version).toBe(2);
    await store.saveSession({ ...session, refreshToken: "ROTATED_CANARY" });
    expect(await readFile(join(root, "session.json"), "utf8")).not.toContain(
      "CANARY",
    );
    expect((await store.loadSession())?.refreshToken).toBe("ROTATED_CANARY");
    await store.clearSession();
    expect(await store.sessionMetadata()).toBeNull();
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
test("a locked keyring keeps the account but blocks authentication", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-vault-"));
  try {
    const vault = new MemoryVault();
    const store = await StateStore.open(root, vault);
    await store.saveSession(session);
    vault.fail = true;
    const before = await readFile(join(root, "session.json"));
    await expect(store.loadSession()).rejects.toThrow("locked");
    expect(await readFile(join(root, "session.json"))).toEqual(before);
    expect((await store.sessionMetadata())?.steamId).toBe(session.steamId);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
test("sign-out removes a session of an unknown version and a damaged one", async () => {
  for (const content of [
    JSON.stringify({ ...session, version: 99 }),
    '{"version":2,"steamId":',
  ]) {
    const root = await mkdtemp(join(tmpdir(), "mygs-vault-"));
    try {
      const vault = new MemoryVault();
      const store = await StateStore.open(root, vault);
      const file = join(root, "session.json");
      await store.saveSession(session);
      const id = (await store.sessionMetadata())!.credentialRef;
      const token = () =>
        vault.get(credentialProfile(root), session.steamId, id);
      await writeFile(file, content, { mode: 0o600 });
      await store.save("library.json", { games: [] });
      await expect(store.loadSession()).rejects.toThrow();
      vault.fail = true;
      await expect(store.clearSession()).rejects.toThrow("locked");
      expect(await readFile(file, "utf8")).toBe(content);
      vault.fail = false;
      expect(await token()).toBe(session.refreshToken);
      await store.clearSession();
      await expect(token()).rejects.toThrow("missing");
      expect(await Bun.file(file).exists()).toBe(false);
      expect(await Bun.file(join(root, "library.json")).exists()).toBe(false);
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  }
});
test("sign-out never follows a linked session file", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-vault-"));
  try {
    const store = await StateStore.open(root, new MemoryVault());
    await writeFile(join(root, "other.json"), "kept");
    await symlink(join(root, "other.json"), join(root, "session.json"));
    await expect(store.clearSession()).rejects.toThrow();
    expect(await readFile(join(root, "other.json"), "utf8")).toBe("kept");
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
test("Secret Service transport never places the token in argv and never unlocks on retrieval", async () => {
  const calls: { args: string[]; input?: string }[] = [];
  const vault = new SecretService(async (args, input) => {
    calls.push({ args, input });
    return args[0] === "search"
      ? "[/item]\nsecret = " + session.refreshToken + "\n"
      : "";
  });
  await vault.put(
    "profile",
    session.steamId,
    "a".repeat(64),
    session.refreshToken,
  );
  await vault.get("profile", session.steamId, "a".repeat(64));
  expect(calls[0].input).toBe(session.refreshToken);
  expect(calls.flatMap((c) => c.args).join(" ")).not.toContain(
    session.refreshToken,
  );
  expect(calls.flatMap((c) => c.args)).not.toContain("--unlock");
});
test("clearing a profile reports an item the keyring keeps", async () => {
  let items = 1;
  let locked = true;
  const calls: string[][] = [];
  const vault = new SecretService(async (args) => {
    calls.push(args);
    if (args[0] === "clear" && !locked) items = 0;
    return items ? "[/item]\nlabel = MyGS Steam account\n" : "";
  });
  await expect(vault.removeProfile("p")).rejects.toThrow("Unlock");
  locked = false;
  await vault.removeProfile("p");
  await vault.removeProfile("p");
  expect(items).toBe(0);
  expect(calls.at(-1)).toEqual([
    "search",
    "application",
    "app.mygs.steam",
    "profile",
    "p",
  ]);
});
test("a fresh Steam session saves and clears its keyring item", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-vault-fresh-"));
  try {
    let stored = false;
    const vault = new SecretService(async (args) => {
      const current = args.includes("app.mygs.steam");
      if (args[0] === "store") stored = true;
      if (args[0] === "search" && current && stored)
        return "[/item]\nsecret = " + session.refreshToken + "\n";
      if (args[0] === "clear") {
        if (!current || !stored) throw new Error("No matching keyring item");
        stored = false;
      }
      return "";
    });
    const store = await StateStore.open(root, vault);
    await store.saveSession(session);
    expect((await store.sessionMetadata())?.version).toBe(2);
    await store.clearSession();
    expect(await store.sessionMetadata()).toBeNull();
    expect(stored).toBe(false);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
test("concurrent policy acknowledgements preserve each authenticated account", async () => {
  const { Consent, CONSENT_VERSION } = await import("../src/consent");
  const root = await mkdtemp(join(tmpdir(), "mygs-consent-race-"));
  try {
    const first = await StateStore.open(root, new MemoryVault()),
      second = await StateStore.open(root, new MemoryVault());
    await new Consent(first).accept(CONSENT_VERSION);
    await Promise.all([
      new Consent(first).bind("76561197960265729", false),
      new Consent(second).bind("76561197960265730", false),
    ]);
    expect((await first.read<any>("consent.json", {})).accounts.sort()).toEqual(
      ["76561197960265729", "76561197960265730"],
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
test("metadata and consent status never request a stored secret or start a connection", async () => {
  const { SteamNetwork } = await import("../src/network");
  const { Consent, CONSENT_VERSION } = await import("../src/consent");
  const root = await mkdtemp(join(tmpdir(), "mygs-vault-status-"));
  try {
    const vault = new MemoryVault(),
      store = await StateStore.open(root, vault);
    await new Consent(store).accept(CONSENT_VERSION);
    await new Consent(store).bind(session.steamId);
    await store.saveSession(session);
    vault.fail = true;
    const network = new SteamNetwork(store, () => {
      throw Error("metadata must not create a network session");
    });
    expect((await new Consent(store).status()).acknowledged).toBe(true);
    expect(await network.status()).toMatchObject({
      authenticated: false,
      session_saved: true,
    });
    network.close();
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
