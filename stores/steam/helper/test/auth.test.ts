import { expect, test } from "bun:test";
import { EventEmitter } from "node:events";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Accounts } from "../src/accounts";
import { Consent, CONSENT_VERSION } from "../src/consent";
import { StateStore, eventually } from "./state-fixture";
class FakeLogin extends EventEmitter {
  loginTimeout = 0;
  refreshToken = "private-token";
  steamID = { getSteamID64: () => "76561197960265729" };
  accountName = "owner";
  cancelled = false;
  codes: string[] = [];
  async startWithQR() {
    return {
      qrChallengeUrl: "https://s.team/q/test",
      validActions: [{ type: 4 }],
    };
  }
  async startWithCredentials(_p: any) {
    return { validActions: [{ type: 2 }], actionRequired: true };
  }
  async submitSteamGuardCode(code: string) {
    this.codes.push(code);
  }
  cancelLoginAttempt() {
    this.cancelled = true;
  }
}
test("QR and Guard states stay bounded and authenticated token is persisted privately", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-auth-"));
  try {
    const store = await StateStore.open(root);
    await new Consent(store).accept(CONSENT_VERSION);
    let session = new FakeLogin();
    let connects = 0;
    const accounts = new Accounts(
      store,
      async () => {
        connects++;
      },
      () => session as any,
    );
    const qr = await accounts.start({ method: "qr" });
    expect(qr.qr_url).toBe("https://s.team/q/test");
    expect(qr.guards).toEqual(["DeviceConfirmation"]);
    expect(JSON.stringify(qr)).not.toContain("private-token");
    const first = session;
    session = new FakeLogin();
    const password = await accounts.start({
      method: "password",
      username: "owner",
      password: "secret",
    });
    expect(first.cancelled).toBe(true);
    expect(password.state).toBe("guard");
    await accounts.submit(password.id, "12345");
    expect(session.codes).toEqual(["12345"]);
    session.emit("authenticated");
    await eventually(
      async () =>
        (await accounts.status(password.id)).state === "authenticated",
      "authentication commit",
    );
    expect((await accounts.status(password.id)).state).toBe("authenticated");
    expect(connects).toBe(1);
    expect((await store.loadSession())?.refreshToken).toBe("private-token");
    expect(JSON.stringify(await accounts.status(password.id))).not.toContain(
      "private-token",
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
test("cancelled and expired login cannot save late credentials", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-auth-"));
  try {
    const store = await StateStore.open(root);
    await new Consent(store).accept(CONSENT_VERSION);
    const session = new FakeLogin();
    const accounts = new Accounts(
      store,
      async () => {},
      () => session as any,
    );
    const login = await accounts.start({ method: "qr" });
    await accounts.cancel(login.id);
    session.emit("authenticated");
    expect(await store.loadSession()).toBe(null);
    expect((await accounts.status(login.id)).state).toBe("cancelled");
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
test("cancelling while credentials are being committed removes the late session", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-auth-"));
  try {
    const store = await StateStore.open(root),
      session = new FakeLogin();
    await new Consent(store).accept(CONSENT_VERSION);
    const save = store.saveSession.bind(store);
    let release!: () => void;
    let entered!: () => void;
    const started = new Promise<void>((r) => (entered = r));
    let clearCount = 0;
    const clear = store.clearSession.bind(store);
    store.clearSession = async () => {
      await clear();
      clearCount++;
    };
    const gate = new Promise<void>((r) => {
      release = r;
    });
    store.saveSession = async (data) => {
      entered();
      await gate;
      await save(data);
    };
    const accounts = new Accounts(
      store,
      async () => {},
      () => session as any,
    );
    const login = await accounts.start({ method: "qr" });
    session.emit("authenticated");
    await started;
    await accounts.cancel(login.id);
    release();
    await eventually(() => clearCount >= 1, "late credential cleanup");
    expect((await accounts.status(login.id)).state).toBe("cancelled");
    expect(await store.loadSession()).toBe(null);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
test("active login status includes pending challenges and stops after cancellation", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-auth-active-"));
  try {
    const store = await StateStore.open(root);
    await new Consent(store).accept(CONSENT_VERSION);
    const login = new FakeLogin();
    const accounts = new Accounts(
      store,
      async () => {},
      () => login as any,
    );
    expect(accounts.hasActiveLogin()).toBe(false);
    const state = await accounts.start({ method: "qr" });
    expect(accounts.hasActiveLogin()).toBe(true);
    await accounts.cancel(state.id);
    expect(accounts.hasActiveLogin()).toBe(false);
    accounts.close();
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
test("a QR attempt reports the scan and the sign-in after approval", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-auth-"));
  try {
    const store = await StateStore.open(root);
    await new Consent(store).accept(CONSENT_VERSION);
    const session = new FakeLogin();
    let release!: () => void;
    const gate = new Promise<void>((r) => (release = r));
    const accounts = new Accounts(
      store,
      async () => {
        await gate;
      },
      () => session as any,
    );
    const login = await accounts.start({ method: "qr" });
    expect(login.progress).toBeUndefined();
    session.emit("remoteInteraction");
    expect((await accounts.status(login.id)).progress).toBe("scanned");
    session.emit("authenticated");
    const signing = await accounts.status(login.id);
    expect(signing.progress).toBe("signing_in");
    expect(["pending", "guard"]).toContain(signing.state);
    release();
    await eventually(
      async () => (await accounts.status(login.id)).state === "authenticated",
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
