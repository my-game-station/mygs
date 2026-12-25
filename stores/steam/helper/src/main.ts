// SPDX-License-Identifier: MIT
import { detectPlayingAccount } from "./identity";
// This read-only entry point has no dependency on MYGS_STEAM_ROOT, authentication
// state or a Steam network session. The streaming host can run it after launch.
if (process.argv.length === 3 && process.argv[2] === "--playing-account") {
  process.stdout.write(JSON.stringify(await detectPlayingAccount()) + "\n");
} else {
  await import("./server");
}
