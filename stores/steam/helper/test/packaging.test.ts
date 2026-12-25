import { expect, test } from "bun:test";
import { mkdtemp, rm } from "node:fs/promises";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { embedDirReads } from "../build";
test("compiled helper is self contained outside the repository and emits only JSON responses", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-steam-package-"));
  try {
    const executable = join(root, "mygs-steam-helper");
    const build = Bun.spawn(
      ["bun", "run", join(import.meta.dir, "../build.ts"), executable],
      { stdout: "pipe", stderr: "pipe" },
    );
    expect(await build.exited).toBe(0);
    // A path baked in at build time breaks the helper on every other machine.
    const binary = Buffer.from(await Bun.file(executable).arrayBuffer());
    expect(binary.includes(join(import.meta.dir, ".."))).toBe(false);
    const probeState = join(root, "probe-must-not-create-state");
    const probe = Bun.spawn([executable, "--playing-account"], {
      cwd: root,
      env: { PATH: process.env.PATH, MYGS_STEAM_ROOT: probeState },
      stdout: "pipe",
      stderr: "pipe",
    });
    const identity = JSON.parse(await new Response(probe.stdout).text());
    expect(identity === null || identity.verified === true).toBe(true);
    expect(await probe.exited).toBe(0);
    expect(await Bun.file(join(probeState, "session.json")).exists()).toBe(
      false,
    );
    expect(await new Response(probe.stderr).text()).toBe("");
    const child = Bun.spawn([executable], {
      cwd: root,
      env: { PATH: process.env.PATH, MYGS_STEAM_ROOT: join(root, "private") },
      stdin: "pipe",
      stdout: "pipe",
      stderr: "pipe",
    });
    const reader = child.stdout.getReader();
    let buffer = "";
    const next = async () => {
      for (;;) {
        const index = buffer.indexOf("\n");
        if (index >= 0) {
          const line = buffer.slice(0, index);
          buffer = buffer.slice(index + 1);
          return JSON.parse(line);
        }
        const chunk = await reader.read();
        if (chunk.done) throw Error("helper exited without a response");
        buffer += Buffer.from(chunk.value).toString();
      }
    };
    child.stdin.write(
      JSON.stringify({ id: "status", operation: "status", payload: {} }) + "\n",
    );
    child.stdin.flush();
    expect((await next()).result).toMatchObject({
      available: true,
      authenticated: false,
      steam_id: null,
      display_name: null,
      error: null,
      session_saved: false,
      consent_required: true,
    });
    child.stdin.write(
      JSON.stringify({ id: "sync", operation: "sync", payload: {} }) + "\n",
    );
    child.stdin.flush();
    expect(await next()).toEqual({
      id: "sync",
      ok: false,
      error: "Connect a Steam account first",
    });
    const request = async (
      operation: string,
      payload: Record<string, unknown> = {},
    ) => {
      child.stdin.write(
        JSON.stringify({ id: operation, operation, payload }) + "\n",
      );
      child.stdin.flush();
      return next();
    };
    expect((await request("consent.status")).result).toMatchObject({
      version: "steam-auth-v1",
      acknowledged: false,
      account_bound: false,
    });
    const rejected = await request("login.start", {
      method: "password",
      username: "CANARY_USER",
      password: "CANARY_PASSWORD",
    });
    expect(rejected).toMatchObject({
      ok: false,
      error_code: "consent_required",
    });
    expect(JSON.stringify(rejected)).not.toContain("CANARY_");
    expect(
      (await request("consent.accept", { version: "old" })).error_code,
    ).toBe("consent_required");
    expect(
      (await request("consent.accept", { version: "steam-auth-v1" })).result,
    ).toMatchObject({ acknowledged: true, account_bound: false });
    expect((await request("status")).result).toMatchObject({
      authenticated: false,
      session_saved: false,
      consent_required: false,
    });
    child.stdin.end();
    expect(await child.exited).toBe(0);
    expect(await new Response(child.stderr).text()).toBe("");
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}, 15_000);

test("files read beside a bundled module are embedded, other location uses refused", async () => {
  const pem = join(import.meta.dir, "../node_modules/@doctormckay/steam-crypto");
  const embedded = await embedDirReads(
    "var k = require('fs').readFileSync(__dirname + '/system.pem');",
    pem,
  );
  expect(embedded).not.toContain("__dirname");
  const key = await Bun.file(join(pem, "system.pem")).text();
  expect(Buffer.from(embedded!.match(/"([^"]+)"/)![1], "base64").toString()).toBe(key);
  expect(await embedDirReads("require(__dirname + '/x.node')", pem)).toBeNull();
});
