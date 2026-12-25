import { test, expect } from "bun:test";
import { mkdtemp, rm } from "node:fs/promises";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { StateStore } from "./state-fixture";
import { SignInBudget } from "../src/sign-in-budget";
const session = {
  steamId: "76561198000000000",
  accountName: "fixture",
  refreshToken: "BUDGET_CANARY_PRIVATE",
};
test("new helpers and native-format records cannot reset a sign-in cooldown", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-sign-in-budget-"));
  const store = await StateStore.open(root);
  let now = 100_000;
  let attempts = 0;
  try {
    const budget = new SignInBudget(store, () => now);
    await expect(
      budget.run(session, async () => {
        attempts++;
        throw { eresult: 84 };
      }),
    ).rejects.toBeDefined();
    now += 30_000;
    await expect(
      new SignInBudget(store, () => now).run(session, async () => attempts++),
    ).rejects.toThrow("cooling down");
    expect(attempts).toBe(1);
    now += 30_001;
    await new SignInBudget(store, () => now).run(
      session,
      async () => attempts++,
    );
    expect(attempts).toBe(2);
    expect(
      JSON.stringify(
        await store.read(`core-auth-budget/${session.steamId}.json`, null),
      ),
    ).not.toContain(session.refreshToken);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
test("rejected token generations remain blocked until explicit fresh authentication", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-sign-in-rejected-"));
  const store = await StateStore.open(root);
  let now = 100_000;
  try {
    await expect(
      new SignInBudget(store, () => now).run(session, async () => {
        throw { eresult: 5 };
      }),
    ).rejects.toBeDefined();
    now += 900_000;
    await expect(
      new SignInBudget(store, () => now).run(session, async () => true),
    ).rejects.toThrow("Sign out");
    expect(
      await new SignInBudget(store, () => now).run(
        { ...session, refreshToken: "NEW_CANARY" },
        async () => true,
      ),
    ).toBe(true);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
test("interactive sign-in flooding is bounded before creating another upstream session", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-interactive-auth-budget-"));
  const store = await StateStore.open(root);
  try {
    for (let n = 0; n < 6; n++) await SignInBudget.enter(store);
    await expect(
      SignInBudget.enter(await StateStore.open(root)),
    ).rejects.toThrow("cooling down");
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
test("the rolling account budget cannot reset at a fixed window boundary", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-auth-boundary-"));
  const store = await StateStore.open(root);
  let now = 278_000;
  try {
    const budget = new SignInBudget(store, () => now);
    for (let n = 0; n < 6; n++) {
      await budget.run(session, async () => true);
      now += 4_000;
    }
    await expect(budget.run(session, async () => true)).rejects.toThrow(
      "cooling down",
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
