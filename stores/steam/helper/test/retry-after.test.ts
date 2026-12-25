import { test, expect } from "bun:test";
import { SafeError } from "../src/errors";
import { Protocol } from "../src/protocol";
import { mkdtemp, rm } from "node:fs/promises";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { StateStore } from "./state-fixture";
import { SignInBudget } from "../src/sign-in-budget";
test("only bounded numeric rate-limit waits cross the helper protocol", async () => {
  for (const value of [
    0,
    37,
    3600,
    3601,
    -1,
    1.5,
    "PRIVATE_CANARY",
    undefined,
  ]) {
    const output: any[] = [];
    const expected =
      typeof value === "number" &&
      Number.isInteger(value) &&
      value >= 0 &&
      value <= 3600
        ? value
        : undefined;
    const error = new SafeError(
      "Steam sign-in is cooling down",
      "rate_limited",
      value as number,
    );
    expect(error.retryAfterSeconds).toBe(expected);
    (error as any).retryAfterSeconds = value;
    const protocol = new Protocol(
      async () => {
        throw error;
      },
      (line) => output.push(JSON.parse(line)),
    );
    await protocol.accept(
      JSON.stringify({ id: "rate", operation: "request", payload: {} }),
    );
    expect(output[0].retry_after).toBe(expected);
    expect(JSON.stringify(output)).not.toContain("PRIVATE_CANARY");
  }
  const output: any[] = [];
  const error = new SafeError("Safe failure", "consent_required");
  (error as any).retryAfterSeconds = 37;
  await new Protocol(
    async () => {
      throw error;
    },
    (line) => output.push(JSON.parse(line)),
  ).accept(JSON.stringify({ id: "other", operation: "request", payload: {} }));
  expect(output[0].retry_after).toBeUndefined();
});
test("sign-in cooldown and cap report their exact longest remaining wait", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-retry-duration-"));
  const store = await StateStore.open(root);
  const session = {
    steamId: "76561198000000000",
    accountName: "fixture",
    refreshToken: "PRIVATE_TOKEN_CANARY",
  };
  let now = 100_000;
  try {
    const budget = new SignInBudget(store, () => now);
    for (let n = 0; n < 6; n++) {
      await budget.run(session, async () => true);
      now += 4_000;
    }
    now = 122_001;
    try {
      await budget.run(session, async () => true);
      throw new Error("should refuse");
    } catch (error) {
      expect((error as SafeError).retryAfterSeconds).toBe(278);
      expect(String(error)).not.toContain(session.refreshToken);
    }
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
test("legacy budget normalization is durable so repeated clicks do not reset the wait", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-retry-legacy-"));
  const store = await StateStore.open(root);
  const session = {
    steamId: "76561198000000000",
    accountName: "fixture",
    refreshToken: "PRIVATE_TOKEN_CANARY",
  };
  let now = 100_000;
  try {
    const budget = new SignInBudget(store, () => now);
    await budget.run(session, async () => true);
    const path = `core-auth-budget/${session.steamId}.json`;
    const old: any = await store.read(path, null);
    delete old.attempt_times;
    old.attempts = 6;
    old.next_allowed = 0;
    await store.save(path, old);
    for (const [clock, remaining] of [
      [100_000, 300],
      [101_000, 299],
    ]) {
      now = clock;
      try {
        await budget.run(session, async () => true);
        throw new Error("should refuse");
      } catch (error) {
        expect((error as SafeError).retryAfterSeconds).toBe(remaining);
      }
    }
    now = 400_000;
    expect(await budget.run(session, async () => true)).toBe(true);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
test("interactive entry reports its actual remaining cap wait", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-retry-entry-"));
  const store = await StateStore.open(root);
  try {
    for (let n = 0; n < 6; n++) await SignInBudget.enter(store, 100_000);
    try {
      await SignInBudget.enter(store, 101_001);
      throw new Error("should refuse");
    } catch (error) {
      expect((error as SafeError).retryAfterSeconds).toBe(299);
    }
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
test("a live sign-in lock reports progress without inventing a numeric deadline", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-signin-busy-"));
  const store = await StateStore.open(root);
  const session = {
    steamId: "76561198000000000",
    accountName: "fixture",
    refreshToken: "PRIVATE_TOKEN_CANARY",
  };
  store.withLock = async () => {
    throw new SafeError("PRIVATE_LOCK_CANARY", "state_busy");
  };
  try {
    for (const operation of [
      () => SignInBudget.enter(store),
      () => new SignInBudget(store).run(session, async () => true),
    ]) {
      try {
        await operation();
        throw new Error("should refuse");
      } catch (error) {
        expect((error as SafeError).code).toBe("signin_in_progress");
        expect((error as SafeError).retryAfterSeconds).toBeUndefined();
        expect(String(error)).not.toContain("PRIVATE_");
      }
    }
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
