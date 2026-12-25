// SPDX-License-Identifier: MIT
import { SafeError, StateStore } from "./storage";

export const CONSENT_VERSION = "steam-auth-v1";
export const CONSENT_NOTICE =
  "MyGS is not affiliated with Valve. MyGS-managed Steam access uses an unofficial integration. Compatibility and continued access are not guaranteed. Review the Steam Subscriber Agreement: https://store.steampowered.com/subscriber_agreement/ . Acknowledgement does not authorize MyGS on Valve's behalf.";

interface Acknowledgement {
  version: string;
  pending: boolean;
  accounts: string[];
  review_required?: boolean;
}

export class Consent {
  constructor(private store: StateStore) {}

  private async read(): Promise<Acknowledgement> {
    const value = await this.store.read<Acknowledgement | null>(
      "consent.json",
      null,
    );
    if (
      value?.version !== CONSENT_VERSION ||
      typeof value.pending !== "boolean" ||
      !Array.isArray(value.accounts) ||
      !value.accounts.every(
        (id) => typeof id === "string" && /^\d{17}$/.test(id),
      )
    )
      return { version: CONSENT_VERSION, pending: false, accounts: [] };
    return value;
  }

  async status() {
    const [value, session] = await Promise.all([
      this.read(),
      this.store.sessionMetadata(),
    ]);
    const account_bound = !!session && value.accounts.includes(session.steamId);
    return {
      version: CONSENT_VERSION,
      acknowledged: session
        ? account_bound
        : !value.review_required &&
          (value.pending || value.accounts.length > 0),
      account_bound,
      notice: CONSENT_NOTICE,
    };
  }

  async accept(version: unknown) {
    if (version !== CONSENT_VERSION)
      throw new SafeError(
        "The Steam account notice has changed. Review it again",
        "consent_required",
      );
    await this.store.withLock("consent", async () => {
      const value = await this.read();
      value.review_required = false;
      const session = await this.store.sessionMetadata();
      if (session) {
        if (!/^\d{17}$/.test(session.steamId))
          throw new SafeError("Steam account identity is invalid");
        if (!value.accounts.includes(session.steamId))
          value.accounts.push(session.steamId);
        value.pending = false;
      } else value.pending = true;
      await this.store.save("consent.json", value);
    });
    return this.status();
  }

  async require(account?: string) {
    const value = await this.read();
    if (
      account
        ? !value.accounts.includes(account)
        : value.review_required ||
          (!value.pending && value.accounts.length === 0)
    )
      throw new SafeError(
        "Review the Steam account notice before signing in",
        "consent_required",
      );
  }

  // Only authenticated upstream identities may be supplied here, never login input.
  async bind(steamId: string, consumePending = true) {
    if (!/^\d{17}$/.test(steamId))
      throw new SafeError("Steam account identity is invalid");
    await this.store.withLock("consent", async () => {
      const value = await this.read();
      if (!value.pending && !value.accounts.includes(steamId)) {
        value.review_required = true;
        await this.store.save("consent.json", value);
        throw new SafeError(
          "Review the Steam account notice before signing in",
          "consent_required",
        );
      }
      if (!value.accounts.includes(steamId)) value.accounts.push(steamId);
      if (consumePending) value.pending = false;
      await this.store.save("consent.json", value);
    });
  }
}
