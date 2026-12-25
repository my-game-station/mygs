// SPDX-License-Identifier: MIT
// Decodes an LZMA-alone stream with the system liblzma through bun:ffi, several times faster
// than the pure JS decoder, which stays the fallback when the library cannot be loaded.
import { dlopen, FFIType, ptr } from "bun:ffi";

const LZMA_FINISH = 3;
const LZMA_OK = 0;
const LZMA_STREAM_END = 1;
// Steam's VZip chunks use dictionaries of a few MiB; refuse anything far beyond that.
const MEMLIMIT = 256n << 20n;
// sizeof(lzma_stream) is 136 on 64-bit liblzma 5; a larger zeroed buffer is LZMA_STREAM_INIT.
const STREAM_BYTES = 256;

type Lib = {
  lzma_alone_decoder(stream: number, memlimit: bigint): number;
  lzma_code(stream: number, action: number): number;
  lzma_end(stream: number): void;
};

function load(path: string): Lib | null {
  try {
    return dlopen(path, {
      lzma_alone_decoder: {
        args: [FFIType.ptr, FFIType.u64],
        returns: FFIType.i32,
      },
      lzma_code: { args: [FFIType.ptr, FFIType.i32], returns: FFIType.i32 },
      lzma_end: { args: [FFIType.ptr], returns: FFIType.void },
    }).symbols as unknown as Lib;
  } catch {
    return null;
  }
}

let lib: Lib | null | undefined;
export function nativeAvailable(path = "liblzma.so.5") {
  if (lib === undefined) lib = load(path);
  return lib !== null;
}

// For tests: load another library path, or none, as a machine without liblzma would.
export function reloadForTests(path: string | null) {
  lib = path === null ? null : load(path);
}

// `data` is an LZMA-alone stream: 5 property bytes, the 64-bit little-endian decoded size,
// then the compressed bytes. Returns null when native decoding cannot be used for it (no
// library, or an unknown or very large size) so the caller decodes with JS; throws on bad data.
export function nativeDecompress(
  data: Uint8Array,
): Uint8Array<ArrayBuffer> | null {
  if (!nativeAvailable() || data.length < 13) return null;
  const size = new DataView(data.buffer, data.byteOffset + 5, 8).getBigUint64(
    0,
    true,
  );
  if (size === 0n || size > 1n << 30n) return null;
  const out = new Uint8Array(Number(size));
  const stream = new BigUint64Array(STREAM_BYTES / 8);
  const handle = ptr(stream);
  const opened = lib!.lzma_alone_decoder(handle, MEMLIMIT);
  if (opened !== LZMA_OK)
    throw Error(`liblzma decoder failed to start (${opened})`);
  try {
    // lzma_stream: next_in, avail_in, total_in, next_out, avail_out, total_out, ...
    stream[0] = BigInt(ptr(data));
    stream[1] = BigInt(data.length);
    stream[3] = BigInt(ptr(out));
    stream[4] = size;
    const result = lib!.lzma_code(handle, LZMA_FINISH);
    if (result !== LZMA_STREAM_END || stream[5] !== size)
      throw Error(
        `LZMA data error (${result === LZMA_OK ? "truncated" : result})`,
      );
    return out;
  } finally {
    lib!.lzma_end(handle);
  }
}
