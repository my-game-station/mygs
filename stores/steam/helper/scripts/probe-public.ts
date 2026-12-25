// SPDX-License-Identifier: MIT
// Anonymous, bounded dependency proof. Does not read an account, download game
// files, or use MYGS_STEAM_ROOT. Only public app metadata is requested.
import "../src/crypto-compat";
import SteamUser from "steam-user";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
const root = await mkdtemp(join(tmpdir(), "mygs-steam-public-"));
const user = new SteamUser({
  dataDirectory: root,
  enablePicsCache: false,
  autoRelogin: false,
});
let done = false;
async function finish(ok: boolean, name?: string) {
  if (done) return;
  done = true;
  clearTimeout(timeout);
  user.logOff();
  await rm(root, { recursive: true, force: true });
  process.stdout.write(
    JSON.stringify({
      ok,
      app_id: "440",
      ...(name ? { title: name } : {}),
      anonymous: true,
      game_files_downloaded: false,
    }) + "\n",
  );
  process.exit(ok ? 0 : 1);
}
const timeout = setTimeout(() => void finish(false), 45_000);
user.on("error", () => void finish(false));
user.once("loggedOn", () => {
  void user
    .getProductInfo([440], [], false)
    .then((result: any) => {
      const name = result.apps?.["440"]?.appinfo?.common?.name;
      return finish(typeof name === "string", name);
    })
    .catch(() => finish(false));
});
user.logOn({ anonymous: true });
