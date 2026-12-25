import { afterEach, expect, test } from "bun:test";
import {
  nativeAvailable,
  nativeDecompress,
  reloadForTests,
} from "../src/lzma-native";
const { LZMA_WORKER } = require("lzma/src/lzma_worker.js");

afterEach(() => reloadForTests("liblzma.so.5"));

function sample(size: number, seed: number) {
  const data = new Uint8Array(size);
  let state = seed;
  for (let i = 0; i < size; i++)
    data[i] =
      (i >> 9) % 3
        ? (state = (state * 1103515245 + 12345) >>> 0) >>> 24
        : (i * seed) & 7;
  return data;
}
const alone = (data: Uint8Array, level = 1) =>
  Uint8Array.from(LZMA_WORKER.compress(data, level), (b: number) => b & 255);

test("liblzma loads on this machine", () => {
  expect(nativeAvailable()).toBe(true);
});

test("liblzma decodes to the same bytes as the JS decoder", () => {
  for (const [size, level] of [
    [1, 1],
    [4096, 1],
    [70_001, 6],
    [1 << 20, 1],
  ]) {
    const data = sample(size, size + level);
    const stream = alone(data, level);
    const native = Buffer.from(nativeDecompress(stream)!);
    expect(native.equals(Buffer.from(data))).toBe(true);
    expect(native.equals(Buffer.from(LZMA_WORKER.decompress(stream)))).toBe(
      true,
    );
  }
}, 60_000);

test("a stream at an offset inside a larger buffer decodes", () => {
  const data = sample(10_000, 3);
  const stream = alone(data);
  const host = new Uint8Array(stream.length + 7);
  host.set(stream, 7);
  expect(
    Buffer.from(nativeDecompress(host.subarray(7))!).equals(Buffer.from(data)),
  ).toBe(true);
});

test("corrupt, truncated or mis-sized streams throw", () => {
  const stream = alone(sample(50_000, 5));
  const corrupt = stream.slice();
  corrupt.fill(0xff, 20, 60);
  expect(() => nativeDecompress(corrupt)).toThrow();
  expect(() =>
    nativeDecompress(stream.subarray(0, stream.length - 100)),
  ).toThrow("LZMA data error");
  for (const size of [50_001n, 49_999n]) {
    const wrong = stream.slice();
    new DataView(wrong.buffer).setBigUint64(5, size, true);
    expect(() => nativeDecompress(wrong)).toThrow("LZMA data error");
  }
});

test("a dictionary beyond the memory limit is refused", () => {
  const stream = alone(sample(1000, 7));
  new DataView(stream.buffer).setUint32(1, 0xffffffff, true);
  expect(() => nativeDecompress(stream)).toThrow();
});

test("unknown sizes and a missing library leave the stream to the JS decoder", () => {
  const stream = alone(sample(1000, 9));
  const unknown = stream.slice();
  unknown.fill(0xff, 5, 13);
  expect(nativeDecompress(unknown)).toBeNull();
  expect(nativeDecompress(stream.subarray(0, 12))).toBeNull();
  reloadForTests("/nonexistent/liblzma.so.5");
  expect(nativeAvailable()).toBe(false);
  expect(nativeDecompress(stream)).toBeNull();
});
