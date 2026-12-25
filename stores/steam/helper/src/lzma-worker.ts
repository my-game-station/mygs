// SPDX-License-Identifier: MIT
// Decodes one LZMA stream per message, with the system liblzma when it loads (lzma-native.ts)
// and otherwise with the pure JS decoder the helper used before, returning the same bytes.
import { nativeDecompress } from "./lzma-native";
const { LZMA_WORKER } = require("lzma/src/lzma_worker.js");
// Assigned after the require: lzma_worker.js installs its own handler inside a worker.
self.onmessage = ({ data: { data, jsOnly } }: MessageEvent<{ data: Uint8Array; jsOnly: boolean }>) => {
  try {
    // Both results own their buffer: a small Buffer from JS can share Node's pool, so copy it.
    const native = jsOnly ? null : nativeDecompress(data);
    const owned =
      native ?? new Uint8Array(Buffer.from(LZMA_WORKER.decompress(data)));
    postMessage({ result: owned, decoder: native ? "liblzma" : "js" }, [
      owned.buffer,
    ]);
  } catch (error) {
    postMessage({ error: String((error as Error)?.message ?? error) });
  }
};
