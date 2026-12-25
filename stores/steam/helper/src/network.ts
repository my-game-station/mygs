// SPDX-License-Identifier: MIT
import "./crypto-compat";
import SteamUser from "steam-user";
import { SignInBudget } from "./sign-in-budget";
import { detectPlayingAccount } from "./identity";
import { randomInt } from "node:crypto";
import { mkdir } from "node:fs/promises";
import { join } from "node:path";
import { appId, toGame, type AppInfo } from "./metadata";
import { SafeError, StateStore, type Session } from "./storage";
import type { ContentSource } from "./installer";
import { reconcileRegistration } from "./registration";
import { Consent } from "./consent";
import { bounded, RequestBudget, requestError } from "./request-budget";
export { bounded } from "./request-budget";
export class SteamNetwork implements ContentSource {
  private user: any;
  private session?: Session;
  private connecting?: Promise<void>;
  private ready = false;
  private playingElsewhere = false;
  private sessionEvent: string | null = null;
  private error: string | null = null;
  // Recoverable failures (network, timeouts, cooling down) are retried by the host
  // without a click, so they are not shown as the account's error.
  private errorRecoverable = false;
  // The saved sign-in was revoked or expired: only a new sign-in fixes it.
  private needsSignIn = false;
  private epoch = 0;
  private cancellationEpoch = 0;
  private personasRequested = new Set<string>();
  constructor(
    private store: StateStore,
    private createUser = (options: any) => new SteamUser(options),
    private budget = new RequestBudget(),
    private signInBudget = new SignInBudget(store),
  ) {}
  private connectingAccount?: string;
  private connectionAbort?: AbortController;
  async connect(session: Session, signal?: AbortSignal) {
    const requestedEpoch = this.cancellationEpoch;
    await new Consent(this.store).require(session.steamId);
    if (requestedEpoch !== this.cancellationEpoch)
      throw new SafeError("Steam connection was cancelled", "cancelled");
    if (signal?.aborted)
      throw new SafeError("Operation cancelled", "cancelled");
    if (this.ready && this.session?.steamId === session.steamId) return;
    if (this.user && this.session?.steamId !== session.steamId) this.close();
    if (this.connecting) {
      if (this.connectingAccount === session.steamId)
        return this.waitForConnection(this.connecting, signal);
      this.close();
    }
    const epoch = ++this.epoch;
    const controller = new AbortController();
    this.connectionAbort = controller;
    this.session = session;
    this.error = null;
    this.connectingAccount = session.steamId;
    let user: any;
    const connection = (async () => {
      await mkdir(join(this.store.root, "protocol"), {
        recursive: true,
        mode: 0o700,
      });
      await this.budget.run(
        async () =>
          this.signInBudget.run(session, async () => {
            if (epoch !== this.epoch || controller.signal.aborted)
              throw new SafeError(
                "Steam connection was cancelled",
                "cancelled",
              );
            user = this.createUser({
              dataDirectory: join(this.store.root, "protocol"),
              enablePicsCache: true,
              autoRelogin: false,
              renewRefreshTokens: true,
            });
            const attemptUser = user;
            this.user = attemptUser;
            const current = () =>
              epoch === this.epoch && this.user === attemptUser;
            // steam-user 5.3.0 retries Fail/ServiceUnavailable logons even when
            // autoRelogin is false. Keep these attempts inside the MyGS budget.
            attemptUser._enqueueLogonAttempt = () => {
              attemptUser.emit("error", { eresult: 20 });
            };
            // Never let steam-user read credentials from the protocol pipe.
            attemptUser.on("steamGuard", () => {
              attemptUser.emit("error", { eresult: 63 });
            });
            attemptUser.on("error", (error: unknown) => {
              if (!current()) return;
              this.ready = false;
              this.error = requestError(error).message;
            });
            attemptUser.on("playingState", (blocked: boolean) => {
              if (!current()) return;
              this.playingElsewhere = blocked === true;
              this.sessionEvent = blocked
                ? "playing_elsewhere"
                : "playing_available";
            });
            attemptUser.on("disconnected", (result: number) => {
              if (!current()) return;
              this.ready = false;
              if ([6, 34, 49, 50].includes(result)) {
                this.playingElsewhere = true;
                this.sessionEvent = "session_replaced";
              } else this.sessionEvent = "disconnected";
              // A drop is recoverable: the host resumes the saved session with
              // backoff, and catalogue requests reconnect on demand.
            });
            attemptUser.on("refreshToken", (token: string) => {
              if (!current()) return;
              session.refreshToken = token;
              void (async () => {
                const saved = await this.store.loadSession();
                if (!current() || saved?.steamId !== session.steamId) return;
                await this.store.saveSession(session);
              })().catch(() => {
                if (current())
                  this.error = "Could not save the renewed Steam session";
              });
            });
            let cleanup = () => {};
            try {
              await bounded(
                new Promise<void>((resolve, reject) => {
                  const onError = (error: unknown) => reject(error);
                  const onOwned = () => {
                    if (!current()) {
                      reject(
                        new SafeError(
                          "Steam connection was cancelled",
                          "cancelled",
                        ),
                      );
                      return;
                    }
                    const identity = attemptUser.steamID?.getSteamID64();
                    if (identity !== session.steamId) {
                      reject(
                        new SafeError(
                          "Steam account identity did not match",
                          "account_mismatch",
                        ),
                      );
                      return;
                    }
                    resolve();
                  };
                  cleanup = () => {
                    attemptUser.off("error", onError);
                    attemptUser.off("ownershipCached", onOwned);
                  };
                  attemptUser.once("error", onError);
                  attemptUser.once("ownershipCached", onOwned);
                  attemptUser.logOn({
                    refreshToken: session.refreshToken,
                    steamID: session.steamId,
                    logonID: randomInt(1, 0x7fffffff),
                    machineName: "MyGS",
                  });
                }),
                90_000,
                controller.signal,
              );
              if (!current())
                throw new SafeError(
                  "Steam connection was cancelled",
                  "cancelled",
                );
              this.ready = true;
              this.error = null;
              this.errorRecoverable = false;
              this.needsSignIn = false;
            } catch (error) {
              if (this.user === attemptUser) this.user = undefined;
              attemptUser.logOff();
              throw error;
            } finally {
              cleanup();
            }
          }),
        { signal: controller.signal },
      );
    })()
      .catch((error) => {
        controller.abort();
        const failure = requestError(error);
        if (epoch === this.epoch) {
          this.ready = false;
          this.error = failure.message;
          this.needsSignIn = signInRequired(failure.code);
          this.errorRecoverable =
            !this.needsSignIn && RECOVERABLE.has(failure.code ?? "");
        }
        throw failure;
      })
      .finally(() => {
        if (epoch === this.epoch) {
          this.connecting = undefined;
          this.connectingAccount = undefined;
          if (!this.ready) this.connectionAbort = undefined;
        }
      });
    this.connecting = connection;
    return this.waitForConnection(connection, signal);
  }
  private async waitForConnection(
    connection: Promise<void>,
    signal?: AbortSignal,
  ) {
    const abort = () => {
      if (this.connecting === connection) {
        this.close();
        this.error = "Steam connection was cancelled";
        this.errorRecoverable = true;
      }
    };
    signal?.addEventListener("abort", abort, { once: true });
    try {
      await bounded(connection, 120_000, signal);
    } finally {
      signal?.removeEventListener("abort", abort);
    }
  }
  private requestSignal(signal?: AbortSignal) {
    const session = this.connectionAbort?.signal;
    return session && signal
      ? AbortSignal.any([session, signal])
      : (session ?? signal);
  }
  /**
   * How long a catalogue request waits for the host's reconnect. The host signs in only
   * when the native core is not busy with a game, so a catalogue request never does.
   */
  reconnectWaitMs = 20_000;
  /**
   * The connected session for a catalogue request. Only an explicit owner action
   * (`signIn`, the coordinator's account verification) signs in here; otherwise a
   * session that is not connected waits for the host's reconnect, then fails with the
   * recoverable `steam_reconnecting`.
   */
  async ensure(signal?: AbortSignal, options: { signIn?: boolean } = {}) {
    const metadata = await this.store.sessionMetadata();
    if (!metadata) throw new SafeError("Connect a Steam account first");
    await new Consent(this.store).require(metadata.steamId);
    // A live connection already owns its authenticated credential. Re-reading
    // Secret Service for every CDN chunk races the native core's token read.
    // Metadata and consent still invalidate signed-out or changed accounts.
    if (this.ready && this.session?.steamId === metadata.steamId) return;
    this.throwLastingFailure();
    if (!options.signIn) return this.waitForReconnect(metadata.steamId, signal);
    const session = await this.store.loadSession();
    if (!session) throw new SafeError("Connect a Steam account first");
    await new Consent(this.store).require(session.steamId);
    await this.connect(session, signal);
  }
  /** A revoked sign-in or another lasting failure stays until the owner acts. */
  private throwLastingFailure() {
    if (
      this.needsSignIn ||
      (this.error && !this.errorRecoverable && !this.connecting)
    )
      throw new SafeError(
        this.error ?? "Steam rejected the saved session",
        this.needsSignIn ? "authentication_failed" : undefined,
      );
  }
  private async waitForReconnect(steamId: string, signal?: AbortSignal) {
    const end = Date.now() + this.reconnectWaitMs;
    for (;;) {
      if (this.ready && this.session?.steamId === steamId) return;
      this.throwLastingFailure();
      const left = end - Date.now();
      if (left <= 0)
        throw new SafeError(
          "Steam is reconnecting. Retry shortly",
          "steam_reconnecting",
        );
      await bounded(
        new Promise((resolve) => setTimeout(resolve, Math.min(250, left))),
        left + 1000,
        signal,
      );
    }
  }
  async reconnect(signal?: AbortSignal) {
    const metadata = await this.store.sessionMetadata();
    if (!metadata) throw new SafeError("Connect a Steam account first");
    await new Consent(this.store).require(metadata.steamId);
    const session = await this.store.loadSession();
    if (!session) throw new SafeError("Connect a Steam account first");
    await new Consent(this.store).require(session.steamId);
    this.close();
    await this.connect(session, signal);
    return this.status(signal);
  }
  private resuming?: Promise<Awaited<ReturnType<SteamNetwork["connection"]>>>;
  /**
   * How long one automatic attempt may take. Shorter than the host's 90-second helper
   * call limit, so a slow Steam never makes the host restart the helper mid-download.
   */
  resumeTimeoutMs = 60_000;
  /**
   * Resume the saved session when it is not connected. The host calls this with backoff,
   * so a host start or a dropped connection needs no manual Reconnect. A connected or
   * connecting session is reused; a revoked sign-in is not attempted again. Concurrent
   * callers share one attempt.
   */
  resume(signal?: AbortSignal) {
    if (!this.resuming) {
      const limit = AbortSignal.timeout(this.resumeTimeoutMs);
      this.resuming = this.resumeOnce(
        signal ? AbortSignal.any([signal, limit]) : limit,
      ).finally(() => {
        this.resuming = undefined;
      });
    }
    return this.resuming;
  }
  private async resumeOnce(signal: AbortSignal) {
    const metadata = await this.store.sessionMetadata();
    if (!metadata || this.needsSignIn) return this.connection();
    if (!(await new Consent(this.store).status()).acknowledged)
      return this.connection();
    if (this.ready && this.session?.steamId === metadata.steamId)
      return this.connection();
    if (this.connecting && this.connectingAccount === metadata.steamId) {
      await this.waitForConnection(this.connecting, signal);
      return this.connection();
    }
    const session = await this.store.loadSession();
    if (!session) return this.connection();
    // Discard a dropped connection before signing in again.
    if (this.user && !this.connecting) this.close();
    await this.connect(session, signal);
    return this.connection();
  }
  /** Cheap account state for the host's reconnect checks; reads no credential. */
  async connection() {
    const metadata = await this.store.sessionMetadata();
    const consent = await new Consent(this.store).status();
    const authenticated =
      !!metadata && this.ready && metadata.steamId === this.session?.steamId;
    return {
      session_saved: !!metadata,
      authenticated,
      connecting: !!this.connecting,
      needs_sign_in: !!metadata && this.needsSignIn,
      consent_required: !consent.acknowledged,
    };
  }
  identity() {
    const identity = this.user?.steamID?.getSteamID64();
    const authenticated =
      this.ready && !!this.session && identity === this.session.steamId;
    return {
      authenticated,
      steam_id: authenticated ? identity : null,
      playing_elsewhere: this.playingElsewhere,
    };
  }
  async status(signal?: AbortSignal) {
    const session = await this.store.sessionMetadata();
    const consent = await new Consent(this.store).status();
    if (!consent.acknowledged && this.user) this.close();
    const playing =
      process.env.MYGS_STEAM_BACKEND === "standalone"
        ? null
        : await detectPlayingAccount();
    if (playing && this.ready) {
      const cached = this.user.users?.[playing.steam_id]?.player_name;
      playing.display_name =
        playing.steam_id === this.session?.steamId
          ? this.user.accountInfo?.name || this.session.accountName
          : cached || null;
      if (
        !playing.display_name &&
        !this.personasRequested.has(playing.steam_id)
      ) {
        this.personasRequested.add(playing.steam_id);
        const user = this.user;
        void this.budget
          .run(() => user.getPersonas([playing.steam_id]), {
            signal: this.requestSignal(signal),
          })
          .catch(() => {});
      }
    }
    const authenticated =
      !!session && this.ready && session.steamId === this.session?.steamId;
    const avatar_hash = authenticated ? this.avatarHash(signal) : null;
    return {
      avatar_hash,
      playing_account: playing,
      playing_elsewhere: this.playingElsewhere,
      session_event: this.sessionEvent,
      available: true,
      authenticated,
      steam_id: authenticated ? this.session!.steamId : null,
      display_name: authenticated
        ? this.user.accountInfo?.name || this.session!.accountName
        : null,
      error: this.errorRecoverable ? null : this.error,
      needs_sign_in: !!session && this.needsSignIn,
      session_saved: !!session,
      consent_required: !consent.acknowledged,
    };
  }
  /**
   * The signed-in account's persona avatar hash (40 hex characters), from the persona
   * steam-user already caches. When it is missing the persona is requested once; the
   * all-zero default avatar counts as none.
   */
  private avatarHash(signal?: AbortSignal): string | null {
    const steamId = this.session!.steamId;
    const raw = this.user?.users?.[steamId]?.avatar_hash;
    const hash = Buffer.isBuffer(raw) ? raw.toString("hex") : "";
    if (/^[0-9a-f]{40}$/.test(hash)) return /^0+$/.test(hash) ? null : hash;
    if (!this.personasRequested.has(steamId)) {
      this.personasRequested.add(steamId);
      const user = this.user;
      void this.budget
        .run(() => user.getPersonas([steamId]), {
          signal: this.requestSignal(signal),
        })
        // A failed request is asked again by a later status.
        .catch(() => this.personasRequested.delete(steamId));
    }
    return null;
  }
  steamId() {
    if (!this.session) throw new SafeError("Connect a Steam account first");
    return this.session.steamId;
  }
  connected() {
    return this.ready;
  }
  async owned(signal?: AbortSignal) {
    await this.ensure(signal);
    return this.user.getOwnedApps().map(String) as string[];
  }
  async ownedDepots(signal?: AbortSignal) {
    await this.ensure(signal);
    return this.user.getOwnedDepots().map(String) as string[];
  }
  async appInfo(id: string, signal?: AbortSignal): Promise<AppInfo> {
    await this.ensure(signal);
    id = appId(id);
    const cached = this.user.picsCache.apps[id]?.appinfo;
    if (cached) return cached;
    const response: any = await this.budget.run(
      () => this.user.getProductInfo([Number(id)], [], true),
      { signal: this.requestSignal(signal) },
    );
    const info = response.apps[id]?.appinfo;
    if (!info) throw new SafeError("Steam app metadata is unavailable");
    return info;
  }
  async manifest(
    app: string,
    depot: string,
    manifest: string,
    signal?: AbortSignal,
  ) {
    await this.ensure(signal);
    const response: any = await this.budget.run(
      () =>
        this.user.getManifest(Number(app), Number(depot), manifest, "public"),
      { signal: this.requestSignal(signal) },
    );
    return response.manifest;
  }
  /** One official Steam Input configuration's details (PublishedFile.GetDetails). */
  async publishedFile(id: string, signal?: AbortSignal) {
    await this.ensure(signal);
    const response: any = await this.budget.run(
      () => this.user.getPublishedFileDetails([id]),
      { signal: this.requestSignal(signal) },
    );
    return response?.files?.[id];
  }
  async depotKey(app: string, depot: string, signal?: AbortSignal) {
    await this.ensure(signal);
    await this.budget.run(
      () => this.user.getDepotDecryptionKey(Number(app), Number(depot)),
      { signal: this.requestSignal(signal) },
    );
  }
  async servers(app: string, signal?: AbortSignal) {
    await this.ensure(signal);
    const response: any = await this.budget.run(
      () => this.user.getContentServers(Number(app)),
      { signal: this.requestSignal(signal) },
    );
    return Array.isArray(response?.servers)
      ? (response.servers as unknown[])
      : [];
  }
  // One attempt: the installer retries chunks itself, each on another server.
  async chunk(
    app: string,
    depot: string,
    sha: string,
    signal?: AbortSignal,
    server?: unknown,
  ) {
    await this.ensure(signal);
    const response: any = await this.budget.run(
      () => this.user.downloadChunk(Number(app), Number(depot), sha, server),
      { signal: this.requestSignal(signal), timeoutMs: 30_000, attempts: 1 },
    );
    if (!Buffer.isBuffer(response.chunk))
      throw new SafeError("Steam CDN returned an invalid chunk response");
    return response.chunk as Buffer;
  }
  /**
   * The games of the last sync's app loop, keyed by the owned apps and Steam's PICS change
   * number then: while both are unchanged no app's info can have changed, so the loop is
   * skipped. Without a change number the loop runs (cached app info costs no request).
   */
  private lastCatalog?: { key: string; infos: Map<string, AppInfo> };
  async sync(
    signal: AbortSignal,
    progress: (n: number, message: string) => void,
  ) {
    const ids = await this.owned(signal);
    const change = Number(this.user?.picsCache?.changenumber);
    const key =
      Number.isFinite(change) && change > 0
        ? `${change}:${[...ids].sort().join(",")}`
        : undefined;
    let infos = new Map<string, AppInfo>();
    if (key && this.lastCatalog?.key === key) {
      infos = new Map(this.lastCatalog.infos);
      progress(1, "Syncing library");
    } else {
      for (let i = 0; i < ids.length; i++) {
        if (signal.aborted) throw new SafeError("Operation cancelled");
        const id = ids[i],
          info = await this.appInfo(id, signal);
        if (
          ["game", "demo", "mod"].includes(
            String(info.common?.type || "").toLowerCase(),
          )
        )
          infos.set(id, info);
        progress((i + 1) / Math.max(ids.length, 1), "Syncing library");
      }
      if (key) this.lastCatalog = { key, infos: new Map(infos) };
    }
    let library: { games: any[]; synced_at: number } = {
      games: [],
      synced_at: Math.floor(Date.now() / 1000),
    };
    await this.catalogUpdate(async () => {
      if (signal.aborted) throw new SafeError("Operation cancelled");
      const installs = await this.store.installs();
      for (const record of Object.values(installs)) {
        if (record.shared) continue;
        let unlock: (() => Promise<void>) | undefined;
        try {
          unlock = await this.store.lock(`app-${record.appId}`);
          const latest = (await this.store.installs())[record.appId];
          if (latest)
            installs[record.appId] = await reconcileRegistration(
              this.store,
              latest,
            );
        } catch (error) {
          // A running game (shared lease) or an active job holds the lock: keep what we know.
          installs[record.appId] =
            error instanceof SafeError &&
            (error.code === "state_busy" ||
              error.code === "steam_cleanup_required")
              ? record
              : { ...record, pending: true };
        } finally {
          await unlock?.();
        }
      }
      const sharedApps = new Set(
        Object.values(installs)
          .filter((record) => record.shared)
          .map((record) => record.appId),
      );
      library = {
        games: [...infos].flatMap(([id, info]) => {
          if (sharedApps.has(id) && !installs[id]) return [];
          const game = toGame(id, info, installs[id]);
          return game ? [game] : [];
        }),
        synced_at: Math.floor(Date.now() / 1000),
      };
      await this.store.save("library.json", library);
    });
    return library;
  }
  private catalogWriting: Promise<void> = Promise.resolve();
  private catalogUpdate(task: () => Promise<void>) {
    const next = this.catalogWriting.then(task);
    this.catalogWriting = next.catch(() => {});
    return next;
  }
  clearPublishing(id: string) {
    return this.markUninstalled(id, "uninstalled");
  }
  markPublishing(id: string) {
    return this.markUninstalled(id, "publishing");
  }
  async markUninstalled(id: string, state = "uninstalled") {
    return this.catalogUpdate(async () => {
      const library = await this.store.read<{
        games: any[];
        synced_at: number | null;
      }>("library.json", { games: [], synced_at: null });
      const game = library.games.find((g) => g.app_id === id);
      if (game) {
        game.installed = false;
        game.launch_readiness = state;
        delete game.launch;
        delete game.executable;
        delete game.install_path;
        delete game.version;
      }
      await this.store.save("library.json", library);
    });
  }
  async refreshGame(id: string, game: unknown) {
    return this.catalogUpdate(async () => {
      const library = await this.store.read<{
        games: any[];
        synced_at: number | null;
      }>("library.json", { games: [], synced_at: null });
      library.games = library.games.filter((g) => g.app_id !== id);
      library.games.push(game);
      await this.store.save("library.json", library);
    });
  }
  close() {
    this.lastCatalog = undefined;
    this.playingElsewhere = false;
    this.sessionEvent = null;
    this.personasRequested.clear();
    this.cancellationEpoch++;
    this.epoch++;
    this.connectionAbort?.abort();
    this.connectionAbort = undefined;
    this.error = null;
    this.errorRecoverable = false;
    this.needsSignIn = false;
    this.connecting = undefined;
    this.connectingAccount = undefined;
    this.ready = false;
    this.session = undefined;
    this.user?.logOff();
    this.user = undefined;
  }
}

/** Failures the host retries with backoff; anything else is shown to the owner. */
const RECOVERABLE = new Set([
  "request_failed",
  "request_timeout",
  "rate_limited",
  "cancelled",
  "signin_in_progress",
  "steam_reconnecting",
]);
/** A revoked or expired saved sign-in, or one for another account. */
function signInRequired(code?: string) {
  return code === "authentication_failed" || code === "account_mismatch";
}
