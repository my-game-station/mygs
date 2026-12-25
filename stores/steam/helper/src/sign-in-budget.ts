// SPDX-License-Identifier: MIT
import { createHash } from "node:crypto";
import { mkdir, stat } from "node:fs/promises";
import { join } from "node:path";
import { SafeError, StateStore, noSymlinks, type Session } from "./storage";

interface State {
  version: number;
  generation: string;
  window_start: number;
  attempts: number;
  failures: number;
  next_allowed: number;
  rejected: boolean;
  attempt_times?: number[];
}
async function authLock<T>(
  store: StateStore,
  name: string,
  operation: () => Promise<T>,
): Promise<T> {
  let acquired = false;
  try {
    return await store.withLock(name, async () => {
      acquired = true;
      return operation();
    });
  } catch (error) {
    if (!acquired && error instanceof SafeError && error.code === "state_busy")
      throw new SafeError(
        "Steam sign-in is already in progress. Wait for it to finish",
        "signin_in_progress",
      );
    throw error;
  }
}
// Same private file, schema, SHA-256 generation and kernel lock as Rust's
// core_auth_budget. Neither a helper restart nor a new native core resets it.
export class SignInBudget {
  constructor(
    private store: StateStore,
    private now = Date.now,
  ) {}
  static async enter(store: StateStore, clock?: number) {
    await authLock(store, "interactive-auth-budget", async () => {
      const now = clock ?? Date.now();
      const saved = await store.read<{ version: number; attempts: number[] }>(
        "interactive-auth-budget.json",
        { version: 1, attempts: [] },
      );
      if (
        saved.version !== 1 ||
        !Array.isArray(saved.attempts) ||
        saved.attempts.length > 6 ||
        !saved.attempts.every((t) => Number.isSafeInteger(t) && t >= 0)
      )
        throw new SafeError("Steam sign-in budget needs repair");
      const attempts = saved.attempts.filter((t) => now - t < 300_000);
      if (attempts.length >= 6)
        throw new SafeError(
          "Steam sign-in is cooling down. Wait and retry",
          "rate_limited",
          Math.ceil((Math.min(...attempts) + 300_000 - now) / 1000),
        );
      attempts.push(now);
      await store.save("interactive-auth-budget.json", {
        version: 1,
        attempts,
      });
    });
  }
  async run<T>(session: Session, task: () => Promise<T>): Promise<T> {
    if (!/^\d{17}$/.test(session.steamId))
      throw new SafeError("Steam account identity is invalid");
    const directory = join(this.store.root, "core-auth-budget");
    await noSymlinks(directory);
    await mkdir(directory, { recursive: true, mode: 0o700 });
    const meta = await stat(directory);
    if (
      !meta.isDirectory() ||
      meta.uid !== process.getuid?.() ||
      (meta.mode & 0o077) !== 0
    )
      throw new SafeError("Steam sign-in budget directory is invalid");
    return authLock(
      this.store,
      `core-auth-budget/${session.steamId}`,
      async () => {
        const path = `core-auth-budget/${session.steamId}.json`;
        let state = await this.store.read<State | null>(path, null);
        if (!state)
          state = {
            version: 1,
            generation: "",
            window_start: 0,
            attempts: 0,
            failures: 0,
            next_allowed: 0,
            rejected: false,
            attempt_times: [],
          };
        if (
          state.version !== 1 ||
          typeof state.generation !== "string" ||
          typeof state.rejected !== "boolean" ||
          ![
            state.window_start,
            state.attempts,
            state.failures,
            state.next_allowed,
          ].every((n) => Number.isSafeInteger(n) && n >= 0)
        )
          throw new SafeError("Steam sign-in budget needs repair");
        const generation = createHash("sha256")
          .update(session.refreshToken)
          .digest("hex");
        if (state.rejected && state.generation !== generation) {
          state.rejected = false;
          state.failures = 0;
          state.next_allowed = 0;
        }
        if (state.rejected)
          throw new SafeError(
            "Steam rejected the saved session. Sign out in Accounts, then sign in again",
            "authentication_failed",
          );
        const clock = this.now();
        if (
          state.attempt_times !== undefined &&
          (!Array.isArray(state.attempt_times) ||
            state.attempt_times.length > 6 ||
            !state.attempt_times.every(
              (n) => Number.isSafeInteger(n) && n >= 0,
            ))
        )
          throw new SafeError("Steam sign-in budget needs repair");
        const upgraded = !state.attempt_times?.length && state.attempts > 0;
        const prior = state.attempt_times?.length
          ? state.attempt_times
          : Array(Math.min(state.attempts, 6)).fill(clock);
        state.attempt_times = prior.filter((t) => clock - t < 300_000);
        state.attempts = state.attempt_times.length;
        state.window_start = state.attempt_times.length
          ? Math.min(...state.attempt_times)
          : clock;
        const retryAt = Math.max(
          state.next_allowed,
          state.attempts >= 6 ? state.window_start + 300_000 : 0,
        );
        if (clock < retryAt) {
          if (upgraded) await this.store.save(path, state);
          throw new SafeError(
            "Steam sign-in is cooling down. Wait and retry",
            "rate_limited",
            Math.ceil((retryAt - clock) / 1000),
          );
        }
        state.attempts++;
        state.attempt_times.push(clock);
        state.generation = generation;
        state.next_allowed = clock + 120_000;
        await this.store.save(path, state);
        try {
          const result = await task();
          state.failures = 0;
          state.next_allowed = this.now() + 3_000;
          await this.store.save(path, state);
          return result;
        } catch (error: any) {
          state.failures = Math.min(state.failures + 1, 32);
          state.rejected = [5, 77, 126].includes(error?.eresult);
          const rate =
            [25, 84, 87].includes(error?.eresult) ||
            error?.status === 429 ||
            error?.statusCode === 429;
          const pause = Math.min(
            300_000,
            30_000 * 2 ** Math.min(state.failures - 1, 4),
          );
          state.next_allowed = this.now() + Math.max(pause, rate ? 60_000 : 0);
          await this.store.save(path, state);
          if (state.rejected)
            throw new SafeError(
              "Steam rejected the saved session. Sign out in Accounts, then sign in again",
              "authentication_failed",
            );
          throw error;
        }
      },
    );
  }
}
