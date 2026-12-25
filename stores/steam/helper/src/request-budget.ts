// SPDX-License-Identifier: MIT
import { SafeError } from "./storage";

interface BudgetOptions {
  baseDelayMs?: number;
  maxDelayMs?: number;
  totalMs?: number;
  random?: () => number;
}

export function requestError(error: unknown): SafeError {
  if (error instanceof SafeError) return error;
  const value = error as any;
  if (rateLimited(value))
    return new SafeError(
      "Steam is rate limiting requests. Try again later",
      "rate_limited",
    );
  // steam-user's CDN adapter verifies chunk SHA-1 and reports this text.
  if (value?.message === "Checksum mismatch")
    return new SafeError(
      "Steam download chunk checksum failed",
      "integrity_failed",
    );
  const auth = (
    {
      5: "Steam username or password was not accepted",
      15: "Steam access was denied",
      43: "The Steam account is disabled",
      63: "Steam Guard code was not accepted",
      65: "Steam Guard code was not accepted",
      85: "Steam Guard code expired",
    } as Record<number, string>
  )[value?.eresult];
  return auth
    ? new SafeError(auth, "authentication_failed")
    : new SafeError(
        "Steam request failed. Check the connection and retry",
        "request_failed",
      );
}

function rateLimited(value: any) {
  // Pinned steam-user's CDN adapter discards headers and returns this exact text.
  return (
    value?.eresult === 84 ||
    value?.status === 429 ||
    value?.statusCode === 429 ||
    value?.response?.status === 429 ||
    value?.message === "HTTP error 429"
  );
}
function transient(value: any) {
  if (value instanceof SafeError) return false;
  // The pinned CDN adapter drops response headers. An automatic retry could
  // violate an unseen Retry-After, so require explicit recovery in that case.
  if (value?.message === "HTTP error 429") return false;
  if (rateLimited(value)) return true;
  if (value?.eresult !== undefined)
    return [10, 16, 20, 48].includes(value.eresult);
  return (
    [
      "ECONNRESET",
      "ECONNREFUSED",
      "ETIMEDOUT",
      "EAI_AGAIN",
      "ENETUNREACH",
      "EHOSTUNREACH",
    ].includes(value?.code) ||
    [502, 503, 504].includes(
      value?.statusCode ?? value?.status ?? value?.response?.status,
    )
  );
}
function retryAfter(error: any) {
  const headers = error?.headers ?? error?.response?.headers;
  const value =
    headers?.get?.("retry-after") ??
    headers?.["retry-after"] ??
    headers?.["Retry-After"];
  if (typeof value !== "string" && typeof value !== "number") return 0;
  const seconds = Number(value);
  if (Number.isFinite(seconds) && seconds >= 0) return seconds * 1000;
  const date = Date.parse(String(value));
  return Number.isFinite(date) ? Math.max(0, date - Date.now()) : 0;
}

export async function bounded<T>(
  promise: Promise<T>,
  milliseconds = 90_000,
  signal?: AbortSignal,
): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let abort = () => {};
  try {
    return await Promise.race([
      promise,
      new Promise<never>((_, reject) => {
        timer = setTimeout(
          () =>
            reject(
              new SafeError(
                "Steam request timed out. Try again",
                "request_timeout",
              ),
            ),
          milliseconds,
        );
        abort = () => reject(new SafeError("Operation cancelled", "cancelled"));
        if (signal?.aborted) abort();
        else signal?.addEventListener("abort", abort, { once: true });
      }),
    ]);
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener("abort", abort);
  }
}

function delay(milliseconds: number, signal?: AbortSignal) {
  return new Promise<void>((resolve, reject) => {
    const finish = () => {
      signal?.removeEventListener("abort", abort);
      resolve();
    };
    const timer = setTimeout(finish, milliseconds);
    const abort = () => {
      clearTimeout(timer);
      signal?.removeEventListener("abort", abort);
      reject(new SafeError("Operation cancelled", "cancelled"));
    };
    if (signal?.aborted) abort();
    else signal?.addEventListener("abort", abort, { once: true });
  });
}

// One finite budget per logical request. A shared instance retains server cooldowns.
export class RequestBudget {
  private cooldownUntil = 0;
  constructor(private options: BudgetOptions = {}) {}

  async run<T>(
    task: () => Promise<T>,
    options: {
      signal?: AbortSignal;
      timeoutMs?: number;
      attempts?: number;
    } = {},
  ): Promise<T> {
    const base = this.options.baseDelayMs ?? 1000;
    const maximum = this.options.maxDelayMs ?? 30_000;
    const end = Date.now() + (this.options.totalMs ?? 120_000);
    const random = this.options.random ?? Math.random;
    const attempts = options.attempts ?? 3;
    for (let attempt = 0; attempt < attempts; attempt++) {
      if (options.signal?.aborted)
        throw new SafeError("Operation cancelled", "cancelled");
      const cooldown = Math.max(0, this.cooldownUntil - Date.now());
      if (cooldown > maximum || Date.now() + cooldown >= end)
        throw new SafeError(
          "Steam is rate limiting requests. Try again later",
          "rate_limited",
        );
      if (cooldown) await delay(cooldown, options.signal);
      try {
        return await bounded(
          Promise.resolve().then(task),
          Math.min(options.timeoutMs ?? 90_000, Math.max(1, end - Date.now())),
          options.signal,
        );
      } catch (error) {
        if (options.signal?.aborted)
          throw new SafeError("Operation cancelled", "cancelled");
        const pause = Math.max(
          retryAfter(error),
          Math.min(maximum, base * 2 ** attempt * (0.75 + random() * 0.5)),
        );
        if (rateLimited(error))
          this.cooldownUntil = Math.max(this.cooldownUntil, Date.now() + pause);
        if (
          !transient(error) ||
          attempt === attempts - 1 ||
          pause > maximum ||
          Date.now() + pause >= end
        )
          throw requestError(error);
        await delay(pause, options.signal);
      }
    }
    throw new SafeError("Steam request failed", "request_failed");
  }
}
