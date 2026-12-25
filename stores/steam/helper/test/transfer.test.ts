import { afterEach, expect, test } from "bun:test";
import {
  lstat,
  mkdir,
  mkdtemp,
  open,
  readFile,
  rename,
  rm,
  symlink,
  writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { createHash } from "node:crypto";
import { StateStore } from "./state-fixture";
import {
  CHUNK_CONCURRENCY,
  ContentServers,
  fileHash,
  Installer,
  steamRunning,
} from "../src/installer";

const roots: string[] = [];
afterEach(async () => {
  await Promise.all(
    roots.splice(0).map((root) => rm(root, { recursive: true, force: true })),
  );
});
const hash = (data: Buffer | string) =>
  createHash("sha1").update(data).digest("hex");
const info = {
  common: { name: "Fixture", type: "Game", oslist: "linux" },
  config: { installdir: "Fixture", launch: {} },
  depots: {
    "10": {
      config: { oslist: "linux", osarch: "64" },
      manifests: { public: { gid: "100", size: "1" } },
    },
    branches: { public: { buildid: "42" } },
  },
};
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
const never = () => new Promise<Buffer>(() => {});

function plan(files: number, chunks: number, size = 1024, compressed?: number) {
  const data = new Map<string, Buffer>();
  const manifest = { files: [] as any[] };
  for (let f = 0; f < files; f++) {
    const parts: Buffer[] = [],
      list: any[] = [];
    for (let c = 0; c < chunks; c++) {
      const bytes = Buffer.alloc(size, `f${f}c${c}|`);
      data.set(hash(bytes), bytes);
      list.push({
        sha: hash(bytes),
        offset: String(c * size),
        cb_original: size,
        ...(compressed === undefined ? {} : { cb_compressed: compressed }),
      });
      parts.push(bytes);
    }
    manifest.files.push({
      filename: `data/${f}.bin`,
      size: String(chunks * size),
      sha_content: hash(Buffer.concat(parts)),
      chunks: list,
    });
  }
  return { data, manifest };
}

type Fetch = (
  sha: string,
  server: unknown,
  call: number,
  signal?: AbortSignal,
) => Promise<Buffer> | Buffer | undefined;
async function fixture(
  p: ReturnType<typeof plan>,
  options: {
    latency?: number;
    servers?: string[];
    fetch?: Fetch;
    tuning?: Record<string, number>;
  } = {},
) {
  const root = await mkdtemp(join(tmpdir(), "mygs-steam-transfer-"));
  roots.push(root);
  const store = await StateStore.open(join(root, "private"));
  const calls: { sha: string; server: unknown }[] = [];
  let inFlight = 0,
    peak = 0;
  const source: any = {
    owned: async () => ["1"],
    appInfo: async () => info,
    steamId: () => "7656",
    manifest: async () => p.manifest,
    chunk: async (
      _app: string,
      _depot: string,
      sha: string,
      signal?: AbortSignal,
      server?: unknown,
    ) => {
      const call = calls.filter((c) => c.sha === sha).length;
      calls.push({ sha, server });
      inFlight++;
      peak = Math.max(peak, inFlight);
      try {
        if (options.latency) await sleep(options.latency);
        const custom = await options.fetch?.(sha, server, call, signal);
        return custom ?? p.data.get(sha)!;
      } finally {
        inFlight--;
      }
    },
    ...(options.servers ? { servers: async () => options.servers } : {}),
  };
  const path = join(root, "library", "steamapps", "common", "Fixture");
  const installer = new Installer(
    store,
    source,
    async () => false,
    options.tuning,
  );
  return {
    root,
    path,
    calls,
    store,
    installer,
    peak: () => peak,
    install: (signal = new AbortController().signal) =>
      installer.install("1", path, "linux", signal, () => {}),
  };
}

async function countDatasync(
  run: () => Promise<unknown>,
  sync = (original: () => Promise<void>) => original(),
) {
  const probePath = join(tmpdir(), `mygs-datasync-probe-${process.pid}`);
  const probe = await open(probePath, "w");
  const proto = Object.getPrototypeOf(probe);
  await probe.close();
  await rm(probePath, { force: true });
  const original = proto.datasync;
  let count = 0;
  proto.datasync = function (...args: unknown[]) {
    count++;
    return sync(() => original.apply(this, args));
  };
  try {
    await run();
  } finally {
    proto.datasync = original;
  }
  return count;
}

test("200 small chunks at 20 ms beat the sixteen-request limit", async () => {
  const p = plan(20, 10, 1024, 512);
  const f = await fixture(p, { latency: 20 });
  const started = performance.now();
  const flushes = await countDatasync(() => f.install());
  const elapsed = performance.now() - started;
  expect(elapsed).toBeLessThan(220);
  expect(f.peak()).toBeGreaterThan(16);
  expect(f.peak()).toBeLessThanOrEqual(64);
  expect(f.calls.length).toBe(200);
  expect(flushes).toBe(20);
  for (const file of p.manifest.files)
    expect(hash(await readFile(join(f.path, file.filename)))).toBe(
      file.sha_content,
    );
});

test("full-size chunks stay within sixteen simultaneous requests", async () => {
  const fullSize = 1024 * 1024;
  const f = await fixture(plan(1, 24, fullSize, fullSize), { latency: 20 });
  await f.install();
  expect(f.calls.length).toBe(24);
  expect(f.peak()).toBeLessThanOrEqual(16);
});

test("fetches continue while full-budget chunks are still flushing", async () => {
  const f = await fixture(plan(32, 1), { latency: 20 });
  let fetchedDuringFlush = false;
  let finishedFlush = false;
  await countDatasync(() => f.install(), async (sync) => {
    await sleep(80);
    if (!finishedFlush) fetchedDuringFlush = f.calls.length > 16;
    finishedFlush = true;
    await sync();
  });
  expect(fetchedDuringFlush).toBe(true);
  expect(f.peak()).toBeLessThanOrEqual(16);
});

test("checkpoints flush newly written data every configured number of bytes", async () => {
  const f = await fixture(plan(1, 10), { tuning: { checkpointBytes: 4096 } });
  expect(await countDatasync(() => f.install())).toBe(1 + 2);
});

test("many small files flush concurrently within the worker limit", async () => {
  const p = plan(64, 1);
  const f = await fixture(p);
  let inFlight = 0;
  let peak = 0;
  const flushes = await countDatasync(() => f.install(), async (sync) => {
    inFlight++;
    peak = Math.max(peak, inFlight);
    try {
      await sleep(20);
      await sync();
    } finally {
      inFlight--;
    }
  });
  expect(peak).toBeGreaterThan(1);
  expect(peak).toBeLessThanOrEqual(CHUNK_CONCURRENCY);
  expect(flushes).toBe(p.manifest.files.length);
  for (const file of p.manifest.files)
    expect(hash(await readFile(join(f.path, file.filename)))).toBe(
      file.sha_content,
    );
});

test("corrupt-once and timeout-once chunks are retried on different servers", async () => {
  const p = plan(2, 4);
  const [corrupt, slow] = [...p.data.keys()];
  const f = await fixture(p, {
    servers: ["a", "b", "c"],
    tuning: { chunkTimeoutMs: 50 },
    fetch: (sha, _server, call) => {
      if (sha === corrupt && call === 0) return Buffer.from("wrong");
      if (sha === slow && call === 0) return never();
    },
  });
  await f.install();
  for (const sha of [corrupt, slow]) {
    const servers = f.calls.filter((c) => c.sha === sha).map((c) => c.server);
    expect(servers.length).toBe(2);
    expect(servers[0]).not.toBe(servers[1]);
  }
  for (const file of p.manifest.files)
    expect(hash(await readFile(join(f.path, file.filename)))).toBe(
      file.sha_content,
    );
});

test("a permanently corrupt chunk fails as integrity_failed after five attempts", async () => {
  const p = plan(1, 3);
  const bad = [...p.data.keys()][1];
  const f = await fixture(p, {
    servers: ["a", "b"],
    fetch: (sha) => (sha === bad ? Buffer.from("wrong") : undefined),
  });
  const error: any = await f.install().catch((e) => e);
  expect(error.code).toBe("integrity_failed");
  expect(f.calls.filter((c) => c.sha === bad).length).toBe(5);
  await expect(readFile(join(f.path, "data/0.bin"))).rejects.toThrow();
});

test("persistent connection errors and timeouts fail with their request codes", async () => {
  for (const [code, fetch] of [
    [
      "request_failed",
      () =>
        Promise.reject(Object.assign(new Error("x"), { code: "ECONNRESET" })),
    ],
    ["request_timeout", never],
  ] as const) {
    const p = plan(1, 1);
    const f = await fixture(p, {
      tuning: { chunkTimeoutMs: 20 },
      fetch: fetch as Fetch,
    });
    const error: any = await f.install().catch((e) => e);
    expect(error.code).toBe(code);
    expect(f.calls.length).toBe(5);
  }
});

test("rate limits are not retried per chunk and propagate as rate_limited", async () => {
  const p = plan(1, 1);
  const f = await fixture(p, {
    fetch: () => Promise.reject({ eresult: 84 }),
  });
  const error: any = await f.install().catch((e) => e);
  expect(error.code).toBe("rate_limited");
  expect(f.calls.length).toBe(1);
});

test("cancel midway stops promptly and resume downloads only unverified chunks", async () => {
  const p = plan(4, 10);
  const controller = new AbortController();
  let returned = 0,
    hang = true;
  const f = await fixture(p, {
    latency: 2,
    fetch: () => {
      if (hang && controller.signal.aborted) return never();
      if (++returned === 15) controller.abort();
    },
  });
  const started = performance.now();
  await expect(f.install(controller.signal)).rejects.toThrow("cancelled");
  expect(performance.now() - started).toBeLessThan(1000);
  await expect(
    readFile(join(f.root, "library/steamapps/appmanifest_1.acf")),
  ).rejects.toThrow();
  const unverified = new Set<string>();
  for (const file of p.manifest.files) {
    const staged = await readFile(
      join(f.path, ".mygs-partial", file.filename),
    ).catch(() => Buffer.alloc(0));
    for (const chunk of file.chunks) {
      const offset = Number(chunk.offset);
      if (hash(staged.subarray(offset, offset + 1024)) !== chunk.sha)
        unverified.add(chunk.sha);
    }
  }
  expect(unverified.size).toBeGreaterThan(0);
  expect(unverified.size).toBeLessThan(40);
  const before = f.calls.length;
  hang = false;
  await f.install();
  const resumed = f.calls.slice(before).map((c) => c.sha);
  expect(new Set(resumed)).toEqual(unverified);
  expect(resumed.length).toBe(unverified.size);
  for (const file of p.manifest.files)
    expect(hash(await readFile(join(f.path, file.filename)))).toBe(
      file.sha_content,
    );
});

test("files are moved into place only after their full hash matches", async () => {
  const p = plan(2, 2);
  p.manifest.files[1].sha_content = "0".repeat(40);
  const f = await fixture(p);
  await expect(f.install()).rejects.toThrow("checksum");
  for (const file of p.manifest.files)
    await expect(readFile(join(f.path, file.filename))).rejects.toThrow();
});

test("an empty file installs with Steam's all-zero checksum and passes a later check", async () => {
  const p = plan(1, 2);
  // Every empty file in a real Steam manifest carries 40 zeros, never the SHA-1 of no bytes.
  p.manifest.files.push({
    filename: "data/empty.as",
    size: "0",
    sha_content: "0".repeat(40),
    chunks: [],
  });
  const f = await fixture(p);
  await f.install();
  expect((await readFile(join(f.path, "data/empty.as"))).length).toBe(0);
  expect(await fileHash(join(f.path, "data/empty.as"))).toBe("0".repeat(40));
  await f.install();
});

test("a pending install is forgotten only once its folder is empty, and then installs elsewhere", async () => {
  const p = plan(2, 2);
  const good = p.manifest.files[1].sha_content;
  p.manifest.files[1].sha_content = "0".repeat(40);
  const f = await fixture(p);
  await expect(f.install()).rejects.toThrow("checksum");
  const other = join(f.root, "other", "steamapps", "common", "Fixture");
  const elsewhere = () =>
    f.installer.install(
      "1",
      other,
      "linux",
      new AbortController().signal,
      () => {},
    );
  await expect(elsewhere()).rejects.toThrow("another installation folder");
  // Staged files are still there: the record stays with them.
  expect(await f.installer.forget("1")).toEqual({ forgotten: false });
  expect((await f.store.installs())["1"]?.pending).toBe(true);
  // A library folder that is missing (a drive that is not mounted) keeps the record.
  const library = dirname(f.path);
  await rename(library, `${library}-away`);
  expect(await f.installer.forget("1")).toEqual({ forgotten: false });
  expect((await f.store.installs())["1"]?.pending).toBe(true);
  await rename(`${library}-away`, library);
  await rm(join(f.path, ".mygs-partial"), { recursive: true });
  expect(await f.installer.forget("1")).toEqual({ forgotten: true });
  expect((await f.store.installs())["1"]).toBeUndefined();
  await expect(lstat(f.path)).rejects.toThrow();
  p.manifest.files[1].sha_content = good;
  await elsewhere();
  // An installed game is never forgotten.
  expect(await f.installer.forget("1")).toEqual({ forgotten: false });
  expect((await f.store.installs())["1"]?.installDir).toBe(other);
});

test("an uninstalled game leaves no folders and installs into another library", async () => {
  const f = await fixture(plan(2, 2));
  await f.install();
  // A save kept in a subfolder keeps that folder; everything else empty goes.
  await mkdir(join(f.path, "saves"));
  await (await open(join(f.path, "saves", "slot1"), "w")).close();
  await f.installer.uninstall("1");
  await expect(lstat(join(f.path, "data"))).rejects.toThrow();
  expect((await lstat(join(f.path, "saves", "slot1"))).isFile()).toBe(true);
  const other = join(f.root, "other", "steamapps", "common", "Fixture");
  await f.installer.install(
    "1",
    other,
    "linux",
    new AbortController().signal,
    () => {},
  );
  expect((await f.store.installs())["1"]).toMatchObject({
    installDir: other,
    pending: false,
  });
});

test("content servers rotate and a failed server is skipped for 60 s", () => {
  let now = 0;
  const servers = new ContentServers(["a", "b", "c"], () => now);
  expect([servers.next(), servers.next(), servers.next()]).toEqual([
    "a",
    "b",
    "c",
  ]);
  servers.fail("a");
  expect([servers.next(), servers.next(), servers.next()]).toEqual([
    "b",
    "c",
    "b",
  ]);
  expect(servers.next(new Set(["b"]))).toBe("c");
  now = 60_001;
  expect([servers.next(), servers.next()]).toEqual(["a", "b"]);
  expect(new ContentServers([]).next()).toBeUndefined();
});

test("only this user's Steam client counts as running, never Proton's steam.exe", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-steam-proc-"));
  roots.push(root);
  const proc = async (pid: string, exe: string) => {
    await mkdir(join(root, pid));
    await symlink(exe, join(root, pid, "exe"));
  };
  await proc("100", "/usr/bin/bash");
  await proc("101", "/games/Proton/files/lib/wine/x86_64-windows/steam.exe");
  await mkdir(join(root, "self"));
  const uid = process.getuid!();
  expect(await steamRunning(root, uid)).toBe(false);
  await proc("102", "/home/u/.local/share/Steam/ubuntu12_32/steam");
  expect(await steamRunning(root, uid)).toBe(true);
  // Another user's client does not block this user's jobs.
  expect(await steamRunning(root, uid + 1)).toBe(false);
});

test("a cancel stops hashing a large file between reads", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-steam-hash-"));
  roots.push(root);
  const path = join(root, "big");
  await writeFile(path, Buffer.alloc(8 << 20, 1));
  const controller = new AbortController();
  controller.abort();
  await expect(fileHash(path, controller.signal)).rejects.toThrow(
    "Operation cancelled",
  );
  expect(await fileHash(path)).toBe(hash(Buffer.alloc(8 << 20, 1)));
});

test("an uninstall finishes while another game's download keeps the helper busy", async () => {
  const a = plan(60, 8, 1 << 20);
  const b = plan(200, 32, 256 << 10);
  const f = await fixture(a);
  await f.install();
  const source: any = (f.installer as any).source;
  source.manifest = async (app: string) => (app === "2" ? b.manifest : a.manifest);
  source.chunk = async (_app: string, _depot: string, sha: string) =>
    a.data.get(sha) ?? b.data.get(sha)!;
  source.owned = async () => ["1", "2"];
  const download = new AbortController();
  let downloaded = false;
  const other = f.installer
    .install("2", join(f.root, "library", "steamapps", "common", "Other"), "linux", download.signal, () => {})
    .then(() => (downloaded = true))
    .catch(() => {});
  await sleep(500);
  await f.installer.uninstall("1");
  const stillDownloading = !downloaded;
  download.abort();
  await other;
  expect(stillDownloading).toBe(true);
  await expect(lstat(join(f.path, "data"))).rejects.toThrow();
}, 60_000);
