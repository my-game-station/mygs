import { afterEach, expect, test } from "bun:test";
import { EventEmitter } from "node:events";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Accounts } from "../src/accounts";
import { SteamNetwork } from "../src/network";
import { StateStore, eventually as waitFor } from "./state-fixture";

const roots: string[] = [];
async function fixture() {
  const root = await mkdtemp(join(tmpdir(), "mygs-consent-"));
  roots.push(root);
  return StateStore.open(root);
}
afterEach(async () => {
  await Promise.all(
    roots.splice(0).map((root) => rm(root, { recursive: true, force: true })),
  );
});

class Login extends EventEmitter {
  loginTimeout = 0;
  refreshToken = "CANARY_REFRESH_TOKEN";
  steamID = { getSteamID64: () => "76561197960265729" };
  accountName = "fixture";
  async startWithQR() {
    return { validActions: [], actionRequired: true };
  }
  cancelLoginAttempt() {}
}

test("unacknowledged login fails before creating an upstream authentication session", async () => {
  const store = await fixture();
  let created = 0;
  const accounts = new Accounts(
    store,
    async () => {},
    () => {
      created++;
      return new Login() as any;
    },
  );
  try {
    await expect(accounts.start({ method: "qr" })).rejects.toThrow("notice");
    expect(created).toBe(0);
  } finally {
    accounts.close();
  }
});

test("saved session with an obsolete acknowledgement never restores authenticated traffic", async () => {
  const store = await fixture();
  await store.saveSession({
    refreshToken: "CANARY_REFRESH_TOKEN",
    steamId: "76561197960265729",
    accountName: "fixture",
  });
  await store.save("consent.json", {
    version: "obsolete",
    pending: false,
    accounts: ["76561197960265729"],
  });
  let created = 0;
  const network = new SteamNetwork(store, () => {
    created++;
    const user = new EventEmitter() as any;
    user.logOn = () =>
      queueMicrotask(() =>
        user.emit("error", new Error("CANARY_REFRESH_TOKEN")),
      );
    user.logOff = () => {};
    return user;
  });
  try {
    const status = await network.status();
    expect(created).toBe(0);
    expect((status as any).consent_required).toBe(true);
    expect(status.authenticated).toBe(false);
    expect(JSON.stringify(status)).not.toContain("CANARY_REFRESH_TOKEN");
  } finally {
    network.close();
  }
});

import { stat } from "node:fs/promises";
import { Consent, CONSENT_VERSION } from "../src/consent";

async function eventually<T>(
  read: () => Promise<T>,
  ready: (value: T) => boolean,
) {
  let value: T;
  await waitFor(async () => {
    value = await read();
    return ready(value);
  });
  return value!;
}

test("acceptance stays private and binds only after verified authentication", async () => {
  const store = await fixture();
  const consent = new Consent(store);
  expect(await consent.accept(CONSENT_VERSION)).toMatchObject({
    acknowledged: true,
    account_bound: false,
  });
  expect((await stat(join(store.root, "consent.json"))).mode & 0o777).toBe(
    0o600,
  );
  const session = new Login();
  const accounts = new Accounts(
    store,
    async () => {},
    () => session as any,
  );
  try {
    const login = await accounts.start({ method: "qr" });
    expect(await store.read("consent.json", {})).toMatchObject({
      pending: true,
      accounts: [],
    });
    session.emit("authenticated");
    await eventually(
      () => accounts.status(login.id),
      (view) => view.state === "authenticated",
    );
    expect(
      await new Consent(await StateStore.open(store.root)).status(),
    ).toMatchObject({ acknowledged: true, account_bound: true });
    expect(await store.read("consent.json", {})).toMatchObject({
      pending: false,
      accounts: ["76561197960265729"],
    });
    const text = JSON.stringify(await consent.status());
    expect(text).not.toContain("CANARY_REFRESH_TOKEN");
    expect(text).not.toContain("76561197960265729");
    await store.clearSession();
    expect(await store.read("consent.json", {})).toMatchObject({
      accounts: ["76561197960265729"],
    });
  } finally {
    accounts.close();
  }
});

test("pending acknowledgement cannot authorize a saved different account or outdated version", async () => {
  const store = await fixture();
  const consent = new Consent(store);
  await expect(consent.accept("stale-policy")).rejects.toThrow("changed");
  await consent.accept(CONSENT_VERSION);
  await store.saveSession({
    steamId: "76561197960265730",
    accountName: "different",
    refreshToken: "CANARY_REFRESH_TOKEN",
  });
  expect(await consent.status()).toMatchObject({
    acknowledged: false,
    account_bound: false,
  });
  await expect(consent.require("76561197960265730")).rejects.toThrow("notice");
  await consent.accept(CONSENT_VERSION);
  expect(await consent.status()).toMatchObject({
    acknowledged: true,
    account_bound: true,
  });
  await expect(consent.require("76561197960265729")).rejects.toThrow("notice");
});

test("sign-out retains prior-account acknowledgement without authorizing a new account", async () => {
  const store = await fixture();
  const consent = new Consent(store);
  await consent.accept(CONSENT_VERSION);
  await consent.bind("76561197960265729");
  await store.saveSession({
    steamId: "76561197960265729",
    accountName: "fixture",
    refreshToken: "CANARY_REFRESH_TOKEN",
  });
  await store.clearSession();
  expect((await consent.status()).acknowledged).toBe(true);
  await consent.require();
  await consent.bind("76561197960265729");
  await expect(consent.bind("76561197960265730")).rejects.toThrow("notice");
  expect((await consent.status()).acknowledged).toBe(false);
  await consent.accept(CONSENT_VERSION);
  await consent.bind("76561197960265730");
  await consent.require("76561197960265729");
  await consent.require("76561197960265730");
});

test("cancelling during final acknowledgement cannot resurrect a committed account", async () => {
  const store = await fixture();
  await new Consent(store).accept(CONSENT_VERSION);
  const save = store.save.bind(store);
  let clears = 0;
  const clear = store.clearSession.bind(store);
  store.clearSession = async () => {
    await clear();
    clears++;
  };
  let release!: () => void;
  let entered!: () => void;
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  const committing = new Promise<void>((resolve) => {
    entered = resolve;
  });
  store.save = async (name, value: any) => {
    if (name === "consent.json" && value.pending === false) {
      entered();
      await gate;
    }
    await save(name, value);
  };
  const session = new Login();
  const accounts = new Accounts(
    store,
    async () => {},
    () => session as any,
  );
  try {
    const login = await accounts.start({ method: "qr" });
    session.emit("authenticated");
    await committing;
    await accounts.cancel(login.id);
    release();
    await waitFor(() => clears >= 1, "final cancelled account cleanup");
    expect((await accounts.status(login.id)).state).toBe("cancelled");
    expect(await store.loadSession()).toBeNull();
  } finally {
    release();
    accounts.close();
  }
});
