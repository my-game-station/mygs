import { expect, test } from "bun:test";
import { createHash, createCipheriv } from "node:crypto";
import { createRequire } from "node:module";
import { mkdtemp, rm } from "node:fs/promises";
import { join } from "node:path";
import { tmpdir } from "node:os";
import SteamUser from "steam-user";
import { SteamNetwork } from "../src/network";
import { SafeError } from "../src/errors";
import { StateStore, eventually } from "./state-fixture";
const require = createRequire(import.meta.url);
const SteamCrypto = require("@doctormckay/steam-crypto");
const AdmZip = require("adm-zip");
test("SteamNetwork.chunk accepts the real pinned steam-user CDN promise contract", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-steam-network-"));
  const bytes = Buffer.from("verified CDN adapter payload"),
    sha = createHash("sha1").update(bytes).digest("hex"),
    key = Buffer.alloc(32, 1);
  const zip = new AdmZip();
  zip.addFile("chunk", bytes);
  const iv = Buffer.alloc(16, 2),
    ivCipher = createCipheriv("aes-256-ecb", key, null);
  ivCipher.setAutoPadding(false);
  const dataCipher = createCipheriv("aes-256-cbc", key, iv);
  const encrypted = Buffer.concat([
    ivCipher.update(iv),
    ivCipher.final(),
    dataCipher.update(zip.toBuffer()),
    dataCipher.final(),
  ]);
  let requests = 0;
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    fetch(request) {
      expect(new URL(request.url).pathname).toBe("/depot/10/chunk/" + sha);
      requests++;
      return new Response(encrypted);
    },
  });
  try {
    const client = new SteamUser({
      dataDirectory: null,
      enablePicsCache: false,
      autoRelogin: false,
    });
    // Only discovery/key boundaries are replaced. The pinned implementation of
    // downloadChunk performs its real HTTP/decrypt/unzip/hash/promise path.
    client.getContentServers = async () => ({
      servers: [
        {
          Host: "127.0.0.1:" + server.port,
          https_support: "none",
          usetokenauth: 0,
        },
      ],
    });
    client.getDepotDecryptionKey = async () => ({ key });
    const network = new SteamNetwork(await StateStore.open(root));
    network.ensure = async () => {};
    Object.assign(network, { user: client });
    expect(await network.chunk("1", "10", sha)).toEqual(bytes);
    expect(requests).toBe(1);
  } finally {
    server.stop(true);
    await rm(root, { recursive: true, force: true });
  }
});
import { EventEmitter } from "node:events";
import { Accounts } from "../src/accounts";
test("replaced login cannot authenticate a new account through an older connection", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-steam-account-binding-")),
    store = await StateStore.open(root),
    users: any[] = [];
  class User extends EventEmitter {
    steamID: any;
    logOn(details: any) {
      this.steamID = { getSteamID64: () => details.steamID };
    }
    logOff() {
      this.emit("disconnected");
    }
  }
  class Login extends EventEmitter {
    loginTimeout = 0;
    constructor(
      public accountName: string,
      public refreshToken: string,
      public steamID: any,
    ) {
      super();
    }
    async startWithQR() {
      return {
        qrChallengeUrl: "https://s.team/q/fixture",
        validActions: [],
        actionRequired: true,
      };
    }
    cancelLoginAttempt() {}
  }
  const network = new SteamNetwork(store, () => {
    const user = new User();
    users.push(user);
    return user;
  });
  let login = new Login("A", "token-a", {
    getSteamID64: () => "76561197960265729",
  });
  const accounts = new Accounts(
    store,
    (s) => network.connect(s),
    () => login as any,
  );
  try {
    await new Consent(store).accept(CONSENT_VERSION);
    const a = await accounts.start({ method: "qr" });
    login.emit("authenticated");
    await eventually(() => users.length === 1, "first network attempt");
    await accounts.cancel(a.id);
    login = new Login("B", "token-b", {
      getSteamID64: () => "76561197960265730",
    });
    const b = await accounts.start({ method: "qr" });
    login.emit("authenticated");
    await eventually(() => users.length === 2, "replacement network attempt");
    expect(users.length).toBe(2);
    users[1].emit("ownershipCached");
    await eventually(
      async () => (await accounts.status(b.id)).state === "authenticated",
      "replacement account commit",
    );
    users[0].emit("ownershipCached");
    expect((await accounts.status(b.id)).state).toBe("authenticated");
    expect((await store.loadSession())?.steamId).toBe("76561197960265730");
    expect(network.steamId()).toBe("76561197960265730");
  } finally {
    accounts.close();
    network.close();
    await rm(root, { recursive: true, force: true });
  }
});

import { Consent, CONSENT_VERSION } from "../src/consent";
import { RequestBudget } from "../src/request-budget";
import { SignInBudget } from "../src/sign-in-budget";

async function networkFixture(
  results: (number | "ready")[],
  baseDelayMs = 1,
  clock?: { now: number },
) {
  const root = await mkdtemp(join(tmpdir(), "mygs-network-budget-"));
  const store = await StateStore.open(root);
  const session = {
    steamId: "76561197960265729",
    refreshToken: "CANARY_REFRESH",
    accountName: "fixture",
  };
  await new Consent(store).accept(CONSENT_VERSION);
  await new Consent(store).bind(session.steamId);
  await store.saveSession(session);
  let logons = 0;
  let lastUser: User;
  const optionsSeen: any[] = [];
  class User extends EventEmitter {
    steamID = { getSteamID64: () => session.steamId };
    logOn(details: any) {
      expect(details.refreshToken).toBe("CANARY_REFRESH");
      const result = results[logons++] ?? 5;
      queueMicrotask(() =>
        result === "ready"
          ? this.emit("ownershipCached")
          : this.emit(
              "error",
              Object.assign(new Error("CANARY_REFRESH"), { eresult: result }),
            ),
      );
    }
    logOff() {
      this.emit("disconnected");
    }
  }
  const network = new SteamNetwork(
    store,
    (options) => {
      optionsSeen.push(options);
      return (lastUser = new User());
    },
    new RequestBudget({ baseDelayMs, maxDelayMs: 1000, totalMs: 2000 }),
    clock ? new SignInBudget(store, () => clock.now) : undefined,
  );
  return {
    network,
    session,
    optionsSeen,
    user: () => lastUser,
    logons: () => logons,
    close: async () => {
      network.close();
      await rm(root, { recursive: true, force: true });
    },
  };
}

test("concurrent restores coalesce and rate limiting persists before another real sign-in", async () => {
  const f = await networkFixture([84, 84, "ready"]);
  try {
    const results = await Promise.allSettled([
      f.network.connect(f.session),
      f.network.connect(f.session),
    ]);
    expect(results.every((result) => result.status === "rejected")).toBe(true);
    expect(f.logons()).toBe(1);
    await expect(f.network.reconnect()).rejects.toThrow("cooling down");
    expect(f.logons()).toBe(1);
    expect((await f.network.status()).authenticated).toBe(false);
    expect(
      f.optionsSeen.every((options) => options.autoRelogin === false),
    ).toBe(true);
  } finally {
    await f.close();
  }
});

test("rejected saved credentials are terminal across repeated status polling", async () => {
  const f = await networkFixture([5]);
  try {
    await expect(f.network.reconnect()).rejects.toThrow();
    for (let i = 0; i < 3; i++) {
      const status = await f.network.status();
      expect(status.authenticated).toBe(false);
      expect(JSON.stringify(status)).not.toContain("CANARY_REFRESH");
    }
    expect(f.logons()).toBe(1);
  } finally {
    await f.close();
  }
});

test("an explicit reconnect cannot reuse a genuinely rejected saved session", async () => {
  const f = await networkFixture([5, "ready"]);
  try {
    expect((await f.network.status()).authenticated).toBe(false);
    expect(f.logons()).toBe(0);
    await expect(f.network.reconnect()).rejects.toThrow();
    expect((await f.network.status()).authenticated).toBe(false);
    expect(f.logons()).toBe(1);
    await expect(f.network.reconnect()).rejects.toThrow("Sign out");
    expect(f.logons()).toBe(1);
  } finally {
    await f.close();
  }
});

test("closing the network aborts a rate-limit delay before another logon", async () => {
  const f = await networkFixture([84, "ready"], 100);
  try {
    const connecting = f.network.connect(f.session);
    const rejected = connecting.catch((error) => error);
    await eventually(() => f.logons() > 0, "initial logon");
    f.network.close();
    expect((await rejected)?.message).toContain("cancelled");
    expect(f.logons()).toBe(1);
  } finally {
    await f.close();
  }
});

test("pinned CDN errors that discard Retry-After stop immediately instead of retrying early", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-cdn-limit-"));
  let requests = 0;
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    fetch() {
      requests++;
      return new Response("CANARY_HTTP_ERROR", {
        status: 429,
        headers: { "Retry-After": "60" },
      });
    },
  });
  try {
    const client = new SteamUser({
      dataDirectory: null,
      enablePicsCache: false,
      autoRelogin: false,
    });
    client.getContentServers = async () => ({
      servers: [
        {
          Host: `127.0.0.1:${server.port}`,
          https_support: "none",
          usetokenauth: 0,
        },
      ],
    });
    client.getDepotDecryptionKey = async () => ({ key: Buffer.alloc(32, 1) });
    const network = new SteamNetwork(
      await StateStore.open(root),
      undefined,
      new RequestBudget({ baseDelayMs: 1 }),
    );
    network.ensure = async () => {};
    Object.assign(network, { user: client });
    await expect(network.chunk("1", "10", "a".repeat(40))).rejects.toThrow(
      "rate limiting",
    );
    expect(requests).toBe(1);
  } finally {
    server.stop(true);
    await rm(root, { recursive: true, force: true });
  }
});

test("refresh-token Guard requests fail safely without falling back to stdin prompts", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-guard-boundary-"));
  const store = await StateStore.open(root);
  const session = {
    steamId: "76561197960265729",
    refreshToken: "CANARY_TOKEN",
    accountName: "fixture",
  };
  await new Consent(store).accept(CONSENT_VERSION);
  await new Consent(store).bind(session.steamId);
  let submitted = 0;
  class User extends EventEmitter {
    logOn() {
      queueMicrotask(() =>
        this.emit("steamGuard", "CANARY_DOMAIN", () => submitted++, true),
      );
    }
    logOff() {}
  }
  const network = new SteamNetwork(
    store,
    () => new User(),
    new RequestBudget({ totalMs: 30 }),
  );
  try {
    await expect(network.connect(session)).rejects.toThrow("Guard");
    expect(submitted).toBe(0);
  } finally {
    network.close();
    await rm(root, { recursive: true, force: true });
  }
});

test("playing session events are observed without kicking or reconnecting another session", async () => {
  const f = await networkFixture(["ready"]);
  try {
    await f.network.connect(f.session);
    f.user().emit("playingState", true, 570);
    expect(await f.network.status()).toMatchObject({
      playing_elsewhere: true,
      session_event: "playing_elsewhere",
    });
    f.user().emit("playingState", false, 0);
    expect((await f.network.status()).playing_elsewhere).toBe(false);
    f.user().emit("disconnected", 34, "CANARY_PRIVATE_EVENT");
    const status = await f.network.status();
    expect(status).toMatchObject({
      authenticated: false,
      playing_elsewhere: true,
      session_event: "session_replaced",
    });
    expect(JSON.stringify(status)).not.toContain("CANARY_PRIVATE_EVENT");
    expect(f.logons()).toBe(1);
  } finally {
    await f.close();
  }
});

test("ready CDN transfers do not reacquire credentials held by native launch preparation", async () => {
  const { Consent, CONSENT_VERSION } = await import("../src/consent");
  const root = await mkdtemp(join(tmpdir(), "mygs-steam-active-transfer-"));
  const store = await StateStore.open(root);
  const session = {
    steamId: "76561197960265729",
    accountName: "fixture",
    refreshToken: "CANARY_PRIVATE",
  };
  let unlock: (() => Promise<void>) | undefined;
  try {
    await new Consent(store).accept(CONSENT_VERSION);
    await new Consent(store).bind(session.steamId);
    await store.saveSession(session);
    const bytes = Buffer.from("active authenticated CDN transfer");
    let downloads = 0;
    const network = new SteamNetwork(store);
    Object.assign(network, {
      ready: true,
      session,
      user: {
        downloadChunk: async () => {
          downloads++;
          return { chunk: bytes };
        },
      },
    });
    // A native launch retrieves the same account's token under this cross-process lock.
    unlock = await (await StateStore.open(root)).lock("credential-session");
    expect(await network.chunk("1", "10", "a".repeat(40))).toEqual(bytes);
    expect(downloads).toBe(1);
    await unlock();
    unlock = undefined;
    await store.clearSession();
    await expect(network.chunk("1", "10", "a".repeat(40))).rejects.toThrow(
      "Connect a Steam account first",
    );
    expect(downloads).toBe(1);
  } finally {
    await unlock?.();
    await rm(root, { recursive: true, force: true });
  }
});

test("CDN chunks go to the chosen server in one attempt and checksum mismatches are integrity failures", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-steam-cdn-server-"));
  const store = await StateStore.open(root);
  const bytes = Buffer.from("chunk from a chosen server");
  const seen: unknown[] = [];
  let failure: unknown;
  try {
    const network = new SteamNetwork(
      store,
      undefined,
      new RequestBudget({ baseDelayMs: 1 }),
    );
    network.ensure = async () => {};
    Object.assign(network, {
      user: {
        getContentServers: async (app: number) => {
          expect(app).toBe(1);
          return { servers: [{ Host: "a" }, { Host: "b" }] };
        },
        downloadChunk: async (...args: unknown[]) => {
          seen.push(args);
          if (failure) throw failure;
          return { chunk: bytes };
        },
      },
    });
    const servers = await network.servers("1");
    expect(servers).toEqual([{ Host: "a" }, { Host: "b" }]);
    expect(
      await network.chunk("1", "10", "a".repeat(40), undefined, servers[1]),
    ).toEqual(bytes);
    expect(seen.at(-1)).toEqual([1, 10, "a".repeat(40), { Host: "b" }]);
    for (const [error, code] of [
      [new Error("Checksum mismatch"), "integrity_failed"],
      [{ statusCode: 503 }, "request_failed"],
    ] as const) {
      failure = error;
      const before = seen.length;
      const thrown: any = await network
        .chunk("1", "10", "a".repeat(40))
        .catch((e) => e);
      expect(thrown.code).toBe(code);
      expect(seen.length - before).toBe(1);
    }
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("status reports the signed-in persona avatar hash and asks for the persona once", async () => {
  const f = await networkFixture(["ready"]);
  try {
    await f.network.connect(f.session);
    const requested: string[][] = [];
    Object.assign(f.user(), {
      users: {},
      getPersonas: async (ids: string[]) => {
        requested.push(ids);
      },
    });
    expect((await f.network.status()).avatar_hash).toBeNull();
    expect((await f.network.status()).avatar_hash).toBeNull();
    expect(requested).toEqual([[f.session.steamId]]);
    const hash = "0123456789abcdef0123456789abcdef01234567";
    (f.user() as any).users[f.session.steamId] = {
      avatar_hash: Buffer.from(hash, "hex"),
    };
    expect((await f.network.status()).avatar_hash).toBe(hash);
    // The all-zero default avatar is no picture: the app shows initials.
    (f.user() as any).users[f.session.steamId] = {
      avatar_hash: Buffer.alloc(20),
    };
    expect((await f.network.status()).avatar_hash).toBeNull();
    f.user().emit("disconnected", 34, "gone");
    expect((await f.network.status()).avatar_hash).toBeNull();
  } finally {
    await f.close();
  }
});

test("a failed persona request is asked again on a later status", async () => {
  const f = await networkFixture(["ready"]);
  try {
    await f.network.connect(f.session);
    let requests = 0;
    Object.assign(f.user(), {
      users: {},
      getPersonas: async () => {
        requests++;
        throw new Error("persona timeout");
      },
    });
    await f.network.status();
    await eventually(() => requests === 1, "first persona request");
    await new Promise((resolve) => setTimeout(resolve, 5));
    await f.network.status();
    await eventually(() => requests === 2, "persona request retried");
  } finally {
    await f.close();
  }
});

// Task 9: a saved session stays connected without a manual Reconnect.
test("a fresh helper does not sign in on status, and resume connects the saved session", async () => {
  const f = await networkFixture(["ready"], 1, { now: Date.now() });
  try {
    for (let i = 0; i < 3; i++)
      expect(await f.network.status()).toMatchObject({
        authenticated: false,
        session_saved: true,
        needs_sign_in: false,
      });
    expect(f.logons()).toBe(0);
    expect(await f.network.resume()).toMatchObject({
      session_saved: true,
      authenticated: true,
      needs_sign_in: false,
    });
    expect(f.logons()).toBe(1);
    expect(await f.network.resume()).toMatchObject({ authenticated: true });
    expect(f.logons()).toBe(1);
  } finally {
    await f.close();
  }
});

test("a dropped connection is resumed without a manual reconnect and shows no retry error", async () => {
  const clock = { now: Date.now() };
  const f = await networkFixture(["ready", "ready"], 1, clock);
  try {
    await f.network.connect(f.session);
    f.user().emit("disconnected", 3, "CANARY_DROP");
    const dropped = await f.network.status();
    expect(dropped).toMatchObject({
      authenticated: false,
      session_saved: true,
      needs_sign_in: false,
      error: null,
    });
    expect(JSON.stringify(dropped)).not.toContain("CANARY_DROP");
    clock.now += 10_000;
    expect(await f.network.resume()).toMatchObject({ authenticated: true });
    expect(f.logons()).toBe(2);
  } finally {
    await f.close();
  }
});

test("catalogue requests after a drop wait for the host's reconnect and never sign in themselves", async () => {
  const clock = { now: Date.now() };
  const f = await networkFixture(["ready", "ready"], 1, clock);
  try {
    await f.network.connect(f.session);
    f.user().emit("disconnected", 3);
    f.network.reconnectWaitMs = 50;
    const failure: any = await f.network.ensure().catch((e) => e);
    expect(failure?.code).toBe("steam_reconnecting");
    expect(f.logons()).toBe(1);
    expect((await f.network.status()).error).toBeNull();
    // A request waiting when the host reconnects carries on.
    f.network.reconnectWaitMs = 5_000;
    const waiting = f.network.ensure();
    clock.now += 10_000;
    await f.network.resume();
    await waiting;
    expect(f.logons()).toBe(2);
  } finally {
    await f.close();
  }
});

test("the explicit account verification may still sign in", async () => {
  const f = await networkFixture(["ready"], 1, { now: Date.now() });
  try {
    await f.network.ensure(undefined, { signIn: true });
    expect((await f.network.status()).authenticated).toBe(true);
    expect(f.logons()).toBe(1);
  } finally {
    await f.close();
  }
});

test("a locked keyring fails the resume recoverably without signing in", async () => {
  const f = await networkFixture(["ready"], 1, { now: Date.now() });
  try {
    // The Secret Service vault reports a locked keyring this way.
    (f.network as any).store.vault.get = async () => {
      throw new SafeError(
        "Unlock the desktop keyring",
        "credential_store_unavailable",
      );
    };
    const failure: any = await f.network.resume().catch((e) => e);
    expect(failure?.code).toBe("credential_store_unavailable");
    expect(await f.network.status()).toMatchObject({
      authenticated: false,
      needs_sign_in: false,
    });
    expect(f.logons()).toBe(0);
  } finally {
    await f.close();
  }
});

test("concurrent resumes make one sign-in attempt", async () => {
  const f = await networkFixture(["ready", "ready"], 1, { now: Date.now() });
  try {
    const results = await Promise.all([
      f.network.resume(),
      f.network.resume(),
      f.network.resume(),
    ]);
    expect(results.every((r) => r.authenticated)).toBe(true);
    expect(f.logons()).toBe(1);
  } finally {
    await f.close();
  }
});

test("a revoked saved session needs sign-in and resume stops signing in", async () => {
  const clock = { now: Date.now() };
  const f = await networkFixture([5, "ready"], 1, clock);
  try {
    const failure: any = await f.network.resume().catch((e) => e);
    expect(failure?.code).toBe("authentication_failed");
    expect(await f.network.status()).toMatchObject({
      authenticated: false,
      needs_sign_in: true,
    });
    clock.now += 3_600_000;
    await f.network.resume().catch(() => {});
    expect((await f.network.status()).needs_sign_in).toBe(true);
    expect(f.logons()).toBe(1);
  } finally {
    await f.close();
  }
});

test("a rate limited resume reports how long to wait and stays recoverable", async () => {
  const f = await networkFixture([84], 1, { now: Date.now() });
  try {
    const failure: any = await f.network.resume().catch((e) => e);
    expect(failure?.code).toBe("rate_limited");
    expect(failure?.retryAfterSeconds).toBeGreaterThanOrEqual(1);
    expect(failure?.retryAfterSeconds).toBeLessThanOrEqual(3600);
    expect(await f.network.status()).toMatchObject({
      authenticated: false,
      needs_sign_in: false,
      error: null,
    });
    expect(f.logons()).toBe(1);
  } finally {
    await f.close();
  }
});

test("a resume that Steam never answers gives up before the host's call limit and stays recoverable", async () => {
  const f = await networkFixture([], 1, { now: Date.now() });
  try {
    // This user never answers a logon.
    Object.assign(f.network, {
      createUser: () => ({
        steamID: { getSteamID64: () => f.session.steamId },
        on() {},
        once() {},
        off() {},
        emit() {},
        logOn() {},
        logOff() {},
      }),
    });
    f.network.resumeTimeoutMs = 50;
    const failure: any = await f.network.resume().catch((e) => e);
    expect(failure?.code).toBe("cancelled");
    expect(await f.network.status()).toMatchObject({
      authenticated: false,
      needs_sign_in: false,
      error: null,
    });
  } finally {
    await f.close();
  }
});

test("a sync skips the app info loop while the owned apps and Steam's change number are unchanged", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-steam-sync-"));
  try {
    const store = await StateStore.open(root);
    const network = new SteamNetwork(store);
    network.ensure = async () => {};
    const user: any = {
      owned: [10, 20],
      getOwnedApps() {
        return this.owned;
      },
      picsCache: { changenumber: 100, apps: {} },
      logOff() {},
    };
    Object.assign(network, { user });
    const asked: string[] = [];
    network.appInfo = async (id: string) => {
      asked.push(id);
      return { common: { type: "game", name: `Game ${id}` } } as any;
    };
    const signal = new AbortController().signal;
    const games = async () =>
      ((await network.sync(signal, () => {})).games as any[]).map(
        (game) => game.app_id,
      );
    expect(await games()).toEqual(["10", "20"]);
    expect(asked).toEqual(["10", "20"]);
    // Nothing changed on Steam: the same games, no app asked.
    expect(await games()).toEqual(["10", "20"]);
    expect(asked).toHaveLength(2);
    // A newer change number, or another owned app, runs the loop again.
    user.picsCache.changenumber = 101;
    await games();
    expect(asked).toHaveLength(4);
    user.owned = [10, 20, 30];
    expect(await games()).toEqual(["10", "20", "30"]);
    expect(asked).toHaveLength(7);
    // Without a change number the loop always runs (cached app info costs no request).
    user.picsCache.changenumber = 0;
    await games();
    await games();
    expect(asked).toHaveLength(13);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("a sync keeps a game installed while its running game holds the install lock", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-steam-sync-busy-"));
  let holder: ReturnType<typeof Bun.spawn> | undefined;
  try {
    const store = await StateStore.open(root);
    await store.saveInstall({
      appId: "10",
      installDir: join(root, "library", "steamapps", "common", "Game"),
      platform: "linux",
      version: "1",
      files: [],
      depots: [],
      manifestHash: "a".repeat(40),
    });
    const network = new SteamNetwork(store);
    network.ensure = async () => {};
    Object.assign(network, {
      user: {
        getOwnedApps: () => [10],
        picsCache: { changenumber: 1, apps: {} },
        logOff() {},
      },
    });
    network.appInfo = async () =>
      ({ common: { type: "game", name: "Game" } }) as any;
    // The guard of a running game holds a shared lease on the same lock file.
    holder = Bun.spawn(["flock", "-s", join(root, "app-10.lock"), "cat"], {
      stdin: "pipe",
      stdout: "ignore",
    });
    await eventually(async () => {
      const probe = Bun.spawn(
        ["flock", "--nonblock", join(root, "app-10.lock"), "true"],
        { stdout: "ignore", stderr: "ignore" },
      );
      return (await probe.exited) !== 0;
    }, "the shared lease");
    const library = await network.sync(new AbortController().signal, () => {});
    expect(library.games[0]).toMatchObject({ installed: true, managed: true });
  } finally {
    (holder?.stdin as any)?.end();
    await holder?.exited;
    await rm(root, { recursive: true, force: true });
  }
});
