// SPDX-License-Identifier: MIT
// Entry point for the compiled-binary check: unzips the chunk file named in argv with
// steam-user's own cdn_compression, as built by build.ts, and prints the SHA-1 of the bytes
// and the decoder the worker used.
import { createHash } from "node:crypto";
import { lastDecoder } from "../src/lzma-pool";
const { unzip } = require("steam-user/components/cdn_compression.js");
const chunk = Buffer.from(await Bun.file(process.argv[2]).arrayBuffer());
const result: Buffer = await unzip(chunk);
process.stdout.write(createHash("sha1").update(result).digest("hex") + "\n" + lastDecoder() + "\n");
