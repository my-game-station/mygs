import { expect, mock, test } from "bun:test";
import { createHash } from "node:crypto";
import { mkdtemp, rm } from "node:fs/promises";
import { join } from "node:path";
import { tmpdir } from "node:os";
import * as pool from "../src/lzma-pool";
const { LZMA_WORKER } = require("lzma/src/lzma_worker.js");
// steam-user's cdn_compression reaches the pool, as the compiled helper's does. Another
// test file may have loaded it with the main thread decoder, so load a fresh copy.
mock.module("lzma", () => pool);
delete require.cache[require.resolve("steam-user/components/cdn_compression.js")];
const { unzip } = require("steam-user/components/cdn_compression.js");

// A VZip chunk as Steam serves it: "VZa", 4 ignored bytes, the 5 LZMA properties, the raw
// stream, then CRC-32 and size of the decoded bytes and "zv". Half random, half text.
function vzipChunk(size: number, seed: number) {
  const data = new Uint8Array(size);
  const text = Buffer.from(`asset ${seed} mip level vertex buffer `);
  let state = seed;
  for (let i = 0; i < size; i++)
    data[i] = (i >> 8) % 2 ? (state = (state * 1103515245 + 12345) >>> 0) >>> 24 : text[i % text.length];
  const alone = Uint8Array.from(LZMA_WORKER.compress(data, 1), (b: number) => b & 255);
  const tail = Buffer.alloc(10);
  tail.writeUInt32LE(Bun.hash.crc32(data), 0);
  tail.writeUInt32LE(size, 4);
  tail.write("zv", 8);
  return {
    data: Buffer.from(data),
    chunk: Buffer.concat([Buffer.from("VZa"), Buffer.alloc(4), alone.subarray(0, 5), alone.subarray(13), tail]),
  };
}

const chunks = Array.from({ length: 4 }, (_, i) => vzipChunk(16384 + i * 777, i + 1));

test("VZip chunks decode through the worker pool to the original bytes", async () => {
  for (const { data, chunk } of chunks) expect((await unzip(chunk)).equals(data)).toBe(true);
  expect(pool.lastDecoder()).toBe("liblzma");
});

test("concurrent decodes on the pool all return their own bytes", async () => {
  const jobs = Array.from({ length: 32 }, (_, i) => chunks[i % chunks.length]);
  const results: Buffer[] = await Promise.all(jobs.map(({ chunk }) => unzip(chunk)));
  results.forEach((result, i) => expect(result.equals(jobs[i].data)).toBe(true));
});

test("a failing decode rejects and the pool keeps working", async () => {
  const bad = Buffer.from(chunks[0].chunk);
  bad.fill(0xff, 12, 40);
  await expect(unzip(bad)).rejects.toThrow();
  expect((await unzip(chunks[1].chunk)).equals(chunks[1].data)).toBe(true);
});

test("a hung decode times out, its worker is replaced and later chunks decode", async () => {
  const big = vzipChunk(1 << 20, 9);
  pool.setTimeoutForTests(1);
  pool.setJsOnlyForTests(true);
  try {
    await expect(unzip(big.chunk)).rejects.toThrow("LZMA decode timed out");
  } finally {
    pool.setTimeoutForTests(60_000);
    pool.setJsOnlyForTests(false);
  }
  expect((await unzip(big.chunk)).equals(big.data)).toBe(true);
}, 60_000);

test("the compiled helper embeds the worker and decodes a VZip chunk", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-steam-lzma-"));
  try {
    const executable = join(root, "probe");
    const build = Bun.spawn(
      ["bun", "run", join(import.meta.dir, "../build.ts"), executable, join(import.meta.dir, "lzma-probe.ts")],
      { stdout: "pipe", stderr: "pipe" },
    );
    expect(await build.exited).toBe(0);
    const binary = Buffer.from(await Bun.file(executable).arrayBuffer());
    expect(binary.includes(join(import.meta.dir, ".."))).toBe(false);
    await Bun.write(join(root, "chunk"), chunks[2].chunk);
    const probe = Bun.spawn([executable, join(root, "chunk")], { cwd: root, stdout: "pipe", stderr: "pipe" });
    // The embedded worker must reach liblzma, not fall back to the slower JS decoder.
    expect((await new Response(probe.stdout).text()).trim()).toBe(
      createHash("sha1").update(chunks[2].data).digest("hex") + "\nliblzma",
    );
    expect(await probe.exited).toBe(0);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}, 30_000);
