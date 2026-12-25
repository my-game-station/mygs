// SPDX-License-Identifier: MIT
// LZMA decoding for steam-user's VZip chunks on worker threads. build.ts points
// steam-user/components/cdn_compression.js here, so `decompress(data, callback)` keeps the
// shape of the `lzma` package; size, CRC and SHA checks stay where steam-user does them.
import { availableParallelism } from "node:os";

type Callback = (result: Uint8Array | null, error?: Error) => void;
type Job = { data: Uint8Array; done: Callback };
type Slot = { worker: Worker; job?: Job; timer?: Timer; dead?: boolean };

export const poolSize = Math.max(1, Math.min(availableParallelism() - 1, 8));
let timeoutMs = 60_000;
const queue: Job[] = [];
const idle: Slot[] = [];
let live = 0;
let decoder = "none";
let jsOnly = false;
// For tests and the compiled probe: which decoder the last successful chunk used.
export const lastDecoder = () => decoder;

function spawn(): Slot {
  const slot: Slot = { worker: new Worker(new URL("./lzma-worker.ts", import.meta.url).href) };
  // Idle workers must not keep the helper alive.
  (slot.worker as Worker & { unref(): void }).unref();
  slot.worker.onmessage = ({ data }) => {
    if (data.error) return settle(slot, null, Error(data.error), true);
    decoder = data.decoder;
    settle(slot, Buffer.from(data.result.buffer, data.result.byteOffset, data.result.byteLength), undefined, true);
  };
  slot.worker.onerror = (event) => settle(slot, null, Error(`LZMA worker failed: ${event.message}`), false);
  slot.worker.addEventListener("close", () => settle(slot, null, Error("LZMA worker exited"), false));
  return slot;
}

function settle(slot: Slot, result: Uint8Array | null, error: Error | undefined, healthy: boolean) {
  const job = slot.job;
  if (!healthy && !slot.dead) {
    slot.dead = true;
    live--;
    if (idle.includes(slot)) idle.splice(idle.indexOf(slot), 1);
    slot.worker.terminate();
  }
  if (!job) return pump();
  clearTimeout(slot.timer);
  slot.job = undefined;
  if (healthy) idle.push(slot);
  job.done(result, error);
  pump();
}

function pump() {
  while (queue.length) {
    let slot = idle.pop();
    if (!slot) {
      if (live >= poolSize) return;
      live++;
      slot = spawn();
    }
    const job = queue.shift()!;
    slot.job = job;
    const running = slot;
    running.timer = setTimeout(() => settle(running, null, Error("LZMA decode timed out"), false), timeoutMs);
    slot.worker.postMessage({ data: job.data, jsOnly });
  }
}

export function decompress(data: Uint8Array, done: Callback) {
  queue.push({ data, done });
  pump();
}

// For tests: a hung worker must fail its chunk well before a real download would notice.
export function setTimeoutForTests(ms: number) {
  timeoutMs = ms;
}

// For tests: liblzma decodes a test chunk in about a millisecond; the JS decoder reliably hangs past 1 ms.
export function setJsOnlyForTests(on: boolean) {
  jsOnly = on;
}
