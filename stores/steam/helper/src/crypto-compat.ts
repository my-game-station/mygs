// SPDX-License-Identifier: MIT
// steam-crypto assumes Node's cipher stream end/read completes synchronously.
// Bun 1.4.0 can return before the final block. Use the synchronous update/final
// APIs for Steam's existing AES envelope, preserving the upstream public API.
import SteamCrypto from "@doctormckay/steam-crypto";
import {
  createCipheriv,
  createDecipheriv,
  createHmac,
  randomBytes,
  timingSafeEqual,
} from "node:crypto";
function encrypt(input: Buffer, key: Buffer, iv = randomBytes(16)) {
  const envelope = createCipheriv("aes-256-ecb", key, null);
  envelope.setAutoPadding(false);
  const content = createCipheriv("aes-256-cbc", key, iv);
  return Buffer.concat([
    envelope.update(iv),
    envelope.final(),
    content.update(input),
    content.final(),
  ]);
}
function decrypt(input: Buffer, key: Buffer, checkHmac = false) {
  const envelope = createDecipheriv("aes-256-ecb", key, null);
  envelope.setAutoPadding(false);
  const iv = Buffer.concat([
    envelope.update(input.subarray(0, 16)),
    envelope.final(),
  ]);
  const content = createDecipheriv("aes-256-cbc", key, iv),
    plain = Buffer.concat([
      content.update(input.subarray(16)),
      content.final(),
    ]);
  if (checkHmac) {
    const expected = createHmac("sha1", key.subarray(0, 16))
      .update(iv.subarray(13))
      .update(plain)
      .digest()
      .subarray(0, 13);
    if (!timingSafeEqual(expected, iv.subarray(0, 13)))
      throw Error("Steam encrypted envelope authentication failed");
  }
  return plain;
}
SteamCrypto.symmetricEncrypt = encrypt;
SteamCrypto.symmetricDecrypt = decrypt;
SteamCrypto.symmetricDecryptECB = (input: Buffer, key: Buffer) => {
  const content = createDecipheriv("aes-256-ecb", key, null);
  return Buffer.concat([content.update(input), content.final()]);
};
