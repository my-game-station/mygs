// SPDX-License-Identifier: MIT
// stdout is reserved for the JSON protocol. Do not attach upstream debug listeners.
import { createInterface } from "node:readline";
import { Accounts } from "./accounts";
import { Consent } from "./consent";
import { Installer } from "./installer";
import { Importer } from "./importer";
import { Mover } from "./mover";
import { appId, toGame } from "./metadata";
import { SteamNetwork } from "./network";
import { Protocol } from "./protocol";
import { SafeError, StateStore } from "./storage";
import { inputConfig } from "./workshop";
process.umask(0o077);
// Upstream warnings can contain server payloads. They are never diagnostics here.
console.log = () => {};
console.debug = () => {};
console.warn = () => {};
console.error = () => {};
process.emitWarning = () => {};
process.on("uncaughtException", () => {
  process.stderr.write("Steam helper stopped after an internal error\n");
  process.exit(1);
});
process.on("unhandledRejection", () => {
  process.stderr.write("Steam helper rejected an internal operation\n");
});
try {
  const store = await StateStore.open(process.env.MYGS_STEAM_ROOT || "");
  const unlock = await store.lock("helper");
  const network = new SteamNetwork(store),
    accounts = new Accounts(
      store,
      (session) => network.connect(session),
      undefined,
      () => network.close(),
    ),
    installer = new Installer(store, network),
    importer = new Importer(store, network),
    mover = new Mover(store);
  const writes = new Set<Promise<unknown>>();
  function track<T>(task: Promise<T>) {
    writes.add(task);
    void task.finally(() => writes.delete(task)).catch(() => {});
    return task;
  }
  let signingOut = false;
  const protocol = new Protocol(
    async (operation, payload, signal, progress) => {
      if (signingOut && operation !== "logout")
        throw new SafeError("Steam sign-out is finishing. Try again shortly");
      switch (operation) {
        case "consent.status":
          return new Consent(store).status();
        case "consent.accept":
          return new Consent(store).accept(payload.version);
        case "account.identity":
          return network.identity();
        case "account.verify":
          // The coordinator's explicit owner verification may sign in.
          await network.ensure(signal, { signIn: true });
          return network.identity();
        case "status":
          return {
            ...(await network.status(signal)),
            login_active: accounts.hasActiveLogin(),
          };
        case "reconnect":
          return network.reconnect(signal);
        // The host's automatic reconnect: a cheap check, then one budgeted attempt.
        case "account.state":
          return {
            ...(await network.connection()),
            login_active: accounts.hasActiveLogin(),
          };
        case "account.resume":
          if (accounts.hasActiveLogin()) return network.connection();
          return network.resume(signal);
        case "login.start":
          return accounts.start(payload);
        case "login.status":
          return accounts.status(payload.id);
        case "login.submit":
          return accounts.submit(payload.id, payload.code);
        case "login.cancel":
          return accounts.cancel(payload.id);
        case "logout":
          signingOut = true;
          try {
            protocol.cancelAll();
            accounts.close();
            await Promise.allSettled([...writes]);
            network.close();
            await store.clearSession();
            return { authenticated: false };
          } finally {
            signingOut = false;
          }
        case "sync":
        case "library":
          return track(network.sync(signal, progress));
        case "install.forget":
          return track(installer.forget(appId(payload.appId)));
        case "import.discard":
          return track(importer.discard(appId(payload.appId)));
        case "import":
          return track(
            (async () => {
              const id = appId(payload.appId);
              const game = await importer.import(
                id,
                payload.sourceDir,
                payload.destinationLibrary,
                payload.platform,
                signal,
                progress,
              );
              await network.refreshGame(id, game);
              return game;
            })(),
          );
        case "move":
          return track(
            (async () => {
              const id = appId(payload.appId);
              const moved = await mover.move(
                id,
                payload.targetDir,
                signal,
                progress,
              );
              const game = toGame(
                id,
                moved.launchInfo || (await network.appInfo(id, signal)),
                moved,
              );
              await network.refreshGame(id, game);
              return game;
            })(),
          );
        case "install":
        case "update":
        case "verify":
        case "repair":
          return track(
            (async () => {
              const id = appId(payload.appId);
              const record = (await store.installs())[id];
              const path = payload.installDir || record?.installDir;
              const platform =
                payload.platform ||
                record?.platform ||
                toGame(id, await network.appInfo(id, signal)).platform;
              const game = await installer.install(
                id,
                path,
                platform,
                signal,
                progress,
                operation,
                payload.language || record?.language || "english",
              );
              await network.refreshGame(id, game);
              return game;
            })(),
          );
        case "install_shared":
          return track(installer.installShared(
            payload.app, payload.game, payload.path, signal, progress,
          ));
        case "shared_status":
          return installer.sharedStatus(payload.app, payload.game, signal);
        case "workshop.fetch": {
          const id = String(payload.id ?? "");
          if (!/^\d{1,20}$/.test(id)) throw new SafeError("Invalid Steam Input configuration", "invalid_request");
          return inputConfig(id, await network.publishedFile(id, signal), undefined, signal);
        }
        case "uninstall":
          return track(
            (async () => {
              const id = appId(payload.appId);
              const result = await installer.uninstall(id);
              await network.markUninstalled(id);
              // Only once the library says uninstalled, so a retry after a failed save still finds the record.
              await installer.dropUninstalled(id);
              return result;
            })(),
          );
        default:
          throw new SafeError("Unsupported Steam operation");
      }
    },
    (line) => process.stdout.write(line),
  );
  const input = createInterface({ input: process.stdin, crlfDelay: Infinity });
  const pending = new Set<Promise<void>>();
  input.on("line", (line) => {
    const request = protocol.accept(line);
    pending.add(request);
    void request.finally(() => pending.delete(request));
  });
  let closing = false;
  async function close() {
    if (closing) return;
    closing = true;
    input.close();
    protocol.cancelAll();
    accounts.close();
    await Promise.allSettled([...pending]);
    network.close();
    await unlock();
    process.exit(0);
  }
  input.on("close", () => void close());
  process.on("SIGTERM", () => void close());
  process.on("SIGINT", () => void close());
} catch {
  process.stderr.write(
    "Steam helper could not open its private state directory\n",
  );
  process.exit(1);
}
