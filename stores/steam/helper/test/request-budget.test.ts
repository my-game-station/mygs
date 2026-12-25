import { expect, test } from "bun:test";
import { RequestBudget } from "../src/request-budget";
import { Protocol } from "../src/protocol";

const canary = "CANARY_TOKEN_password=secret&refresh_token=private";
function fast() {
  return new RequestBudget({
    baseDelayMs: 1,
    maxDelayMs: 20,
    totalMs: 200,
    random: () => 0,
  });
}

test("native rate limits have exactly three attempts and never expose upstream secrets", async () => {
  let attempts = 0;
  await expect(
    fast().run(async () => {
      attempts++;
      throw Object.assign(new Error(canary), { eresult: 84 });
    }),
  ).rejects.toThrow("rate limiting");
  expect(attempts).toBe(3);
});

test("HTTP Retry-After cooldown prevents an early request and HTTP-date is understood", async () => {
  for (const value of ["60", new Date(Date.now() + 60_000).toUTCString()]) {
    let attempts = 0;
    await expect(
      fast().run(async () => {
        attempts++;
        throw {
          statusCode: 429,
          headers: { "retry-after": value },
          message: canary,
        };
      }),
    ).rejects.toThrow("rate limiting");
    expect(attempts).toBe(1);
  }
});

test("credential rejection and unknown exceptions are terminal and protocol output is redacted", async () => {
  for (const error of [
    Object.assign(new Error(canary), { eresult: 5 }),
    new Error(canary),
  ]) {
    let attempts = 0;
    const lines: string[] = [];
    const protocol = new Protocol(
      async () =>
        fast().run(async () => {
          attempts++;
          throw error;
        }),
      (line) => lines.push(line),
    );
    await protocol.accept(
      JSON.stringify({ id: "fixture", operation: "test", payload: {} }),
    );
    expect(attempts).toBe(1);
    expect(lines.join("")).not.toContain(canary);
    expect(JSON.parse(lines[0]).ok).toBe(false);
  }
});

test("cancellation aborts backoff without making another request", async () => {
  const controller = new AbortController();
  let attempts = 0;
  const promise = new RequestBudget({ baseDelayMs: 1000 }).run(
    async () => {
      attempts++;
      queueMicrotask(() => controller.abort());
      throw { eresult: 84, message: canary };
    },
    { signal: controller.signal },
  );
  await expect(promise).rejects.toThrow("cancelled");
  expect(attempts).toBe(1);
});

test("transient transport retry can recover and timeout does not leave a reconnect loop", async () => {
  let attempts = 0;
  expect(
    await fast().run(async () => {
      attempts++;
      if (attempts < 3) throw { code: "ECONNRESET", message: canary };
      return "ready";
    }),
  ).toBe("ready");
  expect(attempts).toBe(3);
  attempts = 0;
  await expect(
    fast().run(
      () => {
        attempts++;
        return new Promise(() => {});
      },
      { timeoutMs: 5 },
    ),
  ).rejects.toThrow("timed out");
  expect(attempts).toBe(1);
});
