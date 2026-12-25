import { StateStore as Store } from "../src/storage";
import type { CredentialVault } from "../src/credentials";
const secrets = new Map<string, string>();
export class MemoryVault implements CredentialVault {
  fail = false;
  private key(p: string, a: string, id: string) {
    return `${p}:${a}:${id}`;
  }
  async get(p: string, a: string, id: string) {
    if (this.fail) throw Error("keyring locked");
    const token = secrets.get(this.key(p, a, id));
    if (token === undefined) throw Error("credential missing");
    return token;
  }
  async put(p: string, a: string, id: string, token: string) {
    if (this.fail) throw Error("keyring locked");
    secrets.set(this.key(p, a, id), token);
  }
  async remove(p: string, a: string, id: string) {
    if (this.fail) throw Error("keyring locked");
    secrets.delete(this.key(p, a, id));
  }
  async removeProfile(p: string) {
    if (this.fail) throw Error("keyring locked");
    for (const key of secrets.keys())
      if (key.startsWith(`${p}:`)) secrets.delete(key);
  }
}
export type StateStore = Store;
export const StateStore = {
  open: (root: string) => Store.open(root, new MemoryVault()),
};
export async function eventually(
  check: () => boolean | Promise<boolean>,
  label = "expected state",
) {
  const deadline = Date.now() + 2000;
  while (!(await check())) {
    if (Date.now() > deadline) throw Error(`Timed out waiting for ${label}`);
    await new Promise((r) => setTimeout(r, 1));
  }
}
