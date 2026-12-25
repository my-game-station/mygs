import { test, expect } from "bun:test";
import { mkdtemp, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { StateStore } from "./state-fixture";
const fence = (app = "620", recoverable = true) => ({
  version: 1,
  app,
  recoverable,
  boot: "00000000-0000-0000-0000-000000000000",
  survivors: [{ pid: 123, birth: 456 }],
});
test("content writer fencing remains authoritative after a coordinator owner disappears", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-writer-fence-"));
  try {
    const store = await StateStore.open(root);
    await store.save("core-session-writers.json", fence());
    await expect(store.lock("app-620")).rejects.toThrow("cleanup needs review");
    const other = await store.lock("app-621");
    await other();
    await store.save("core-session-writers.json", fence("620", false));
    await expect(store.lock("app-621")).rejects.toThrow("cleanup needs review");
    await rm(join(root, "core-session-writers.json"));
    const recovered = await store.lock("app-620");
    await recovered();
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
test("unreadable or substituted writer evidence never authorizes content writes", async () => {
  const root = await mkdtemp(join(tmpdir(), "mygs-writer-fence-"));
  try {
    const store = await StateStore.open(root);
    await store.save("core-session-writers.json", {});
    await expect(store.lock("app-620")).rejects.toThrow("cleanup needs review");
    await rm(join(root, "core-session-writers.json"));
    await writeFile(join(root, "outside"), JSON.stringify(fence("621")), {
      mode: 0o600,
    });
    await symlink(
      join(root, "outside"),
      join(root, "core-session-writers.json"),
    );
    await expect(store.lock("app-620")).rejects.toThrow("cleanup needs review");
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
