// SPDX-License-Identifier: MIT
import { randomUUID } from "node:crypto";
import {
  LoginSession,
  EAuthTokenPlatformType,
  EAuthSessionGuardType,
} from "steam-session";
import { SafeError, StateStore, type Session } from "./storage";
import { Consent } from "./consent";
import { SignInBudget } from "./sign-in-budget";
export interface LoginState {
  id: string;
  state: string;
  qr_url?: string;
  guards: string[];
  expires_at: number;
  error?: string;
  error_code?: string;
  /** scanned: the QR was scanned; signing_in: approved, MyGS is finishing the sign-in. */
  progress?: "scanned" | "signing_in";
}
export function authenticationError(error: unknown) {
  const code = (error as any)?.eresult;
  return (
    (
      {
        5: "Steam username or password was not accepted",
        63: "Steam Guard code was not accepted",
        65: "Steam Guard code was not accepted",
        85: "Steam Guard code expired",
        84: "Steam is rate limiting sign-in. Try again later",
        43: "The Steam account is disabled",
        15: "Steam access was denied",
        20: "Steam is unavailable. Try again later",
      } as Record<number, string>
    )[code] || "Steam authentication failed. Retry or reconnect your account"
  );
}
export class Accounts {
  private current?: {
    session: LoginSession;
    view: LoginState;
    timer: ReturnType<typeof setTimeout>;
    committing?: boolean;
  };
  constructor(
    private store: StateStore,
    private connect: (session: Session) => Promise<void>,
    private create = () => new LoginSession(EAuthTokenPlatformType.SteamClient),
    private cancelConnection = () => {},
  ) {}
  private expire() {
    if (
      this.current &&
      ["pending", "guard"].includes(this.current.view.state) &&
      this.current.view.progress !== "signing_in" &&
      Date.now() / 1000 >= this.current.view.expires_at
    ) {
      this.current.session.cancelLoginAttempt();
      this.current.view.state = "expired";
    }
  }
  private attempt(id: unknown) {
    this.expire();
    if (typeof id !== "string" || !this.current || this.current.view.id !== id)
      throw new SafeError("Steam login request was not found");
    return this.current;
  }
  private view(view = this.current!.view) {
    return { ...view, guards: [...view.guards] };
  }
  async start(payload: Record<string, unknown>) {
    if (!["qr", "password"].includes(String(payload.method)))
      throw new SafeError("Choose QR or password sign-in");
    if (await this.store.sessionMetadata())
      throw new SafeError(
        "Sign out before connecting a different Steam account",
      );
    await new Consent(this.store).require();
    if (this.current?.committing)
      throw new SafeError("Steam sign-in is finishing. Try again shortly");
    if (this.current) {
      this.cancelConnection();
      this.current.view.state = "cancelled";
      this.current.session.cancelLoginAttempt();
      clearTimeout(this.current.timer);
    }
    await SignInBudget.enter(this.store);
    const session = this.create();
    session.loginTimeout = 5 * 60 * 1000;
    const view: LoginState = {
      id: randomUUID(),
      state: "pending",
      guards: [],
      expires_at: Math.floor(Date.now() / 1000) + 300,
    };
    const timer = setTimeout(() => {
      if (
        this.current?.view.id === view.id &&
        ["pending", "guard"].includes(view.state)
      ) {
        session.cancelLoginAttempt();
        view.state = "expired";
      }
    }, 300_000);
    timer.unref();
    this.current = { session, view, timer };
    const active = () =>
      this.current?.view.id === view.id &&
      ["pending", "guard"].includes(view.state);
    session.on("error", (error) => {
      if (active()) {
        view.state = "error";
        view.error = authenticationError(error);
        clearTimeout(timer);
      }
    });
    session.on("timeout", () => {
      if (active()) view.state = "expired";
      clearTimeout(timer);
    });
    session.on("remoteInteraction", () => {
      if (active() && !view.progress) view.progress = "scanned";
    });
    session.on("authenticated", () => {
      if (!active()) return;
      clearTimeout(timer);
      view.progress = "signing_in";
      void (async () => {
        try {
          const credentials = {
            refreshToken: session.refreshToken,
            steamId: session.steamID!.getSteamID64(),
            accountName: session.accountName,
          };
          if (!credentials.refreshToken || !active()) return;
          await new Consent(this.store).bind(credentials.steamId, false);
          if (!active()) return;
          await this.connect(credentials);
          if (!active()) return;
          const attempt = this.current!;
          attempt.committing = true;
          try {
            await this.store.saveSession(credentials);
            if (!active()) {
              await this.store.clearSession();
              return;
            }
            await new Consent(this.store).bind(credentials.steamId);
            if (!active()) {
              await this.store.clearSession();
              return;
            }
            view.state = "authenticated";
          } finally {
            attempt.committing = false;
          }
        } catch (error) {
          if (active()) {
            view.state = "error";
            view.error = authenticationError(error);
            if (error instanceof SafeError && error.code) {
              view.error = error.message;
              view.error_code = error.code;
            }
          }
        }
      })();
    });
    try {
      let result;
      if (payload.method === "qr") result = await session.startWithQR();
      else {
        if (
          typeof payload.username !== "string" ||
          !payload.username.trim() ||
          typeof payload.password !== "string" ||
          !payload.password
        )
          throw new SafeError("Steam username and password are required");
        result = await session.startWithCredentials({
          accountName: payload.username,
          password: payload.password,
        });
      }
      if (active()) {
        view.guards = (result.validActions || []).map(
          (action) => EAuthSessionGuardType[action.type] || "Unknown",
        );
        if ("qrChallengeUrl" in result) view.qr_url = result.qrChallengeUrl;
        view.state = result.actionRequired ? "guard" : "pending";
      }
      return this.view(view);
    } catch (error) {
      session.cancelLoginAttempt();
      clearTimeout(timer);
      view.state = "error";
      view.error =
        error instanceof SafeError ? error.message : authenticationError(error);
      return this.view(view);
    }
  }
  hasActiveLogin() {
    return (
      !!this.current &&
      (!!this.current.committing ||
        ["pending", "guard"].includes(this.current.view.state))
    );
  }
  async status(id: unknown) {
    this.attempt(id);
    return this.view();
  }
  async submit(id: unknown, code: unknown) {
    const attempt = this.attempt(id);
    if (!["pending", "guard"].includes(attempt.view.state))
      throw new SafeError("Steam login is no longer waiting for a code");
    if (typeof code !== "string" || !/^[A-Za-z0-9]{5,8}$/.test(code))
      throw new SafeError("Enter a valid Steam Guard code");
    try {
      await attempt.session.submitSteamGuardCode(code);
      attempt.view.error = undefined;
      return this.view(attempt.view);
    } catch (error) {
      throw new SafeError(authenticationError(error));
    }
  }
  async cancel(id: unknown) {
    const attempt = this.attempt(id);
    if (attempt.view.state === "authenticated")
      throw new SafeError("Sign out to disconnect this Steam account");
    this.cancelConnection();
    attempt.session.cancelLoginAttempt();
    clearTimeout(attempt.timer);
    attempt.view.state = "cancelled";
    return this.view();
  }
  close() {
    this.cancelConnection();
    if (this.current) {
      this.current.session.cancelLoginAttempt();
      clearTimeout(this.current.timer);
      this.current.view.state = "cancelled";
    }
  }
}
