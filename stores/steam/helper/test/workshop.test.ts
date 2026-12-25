// SPDX-License-Identifier: MIT
import { expect, test } from "bun:test";
import { inputConfig, MAX_CONFIG_BYTES, textVdf } from "../src/workshop";

const vdf = '"controller_mappings"\n{\n\t"version" "3"\n}\n';
const ugc = "https://cloud-3.steamusercontent.com/ugc/1/ABC/";
const details = (over: Record<string, unknown> = {}) => ({
  publishedfileid: "123",
  result: 1,
  consumer_appid: 241100,
  file_size: vdf.length,
  file_url: ugc,
  filename: "controller_config/game_xboxone.vdf",
  time_updated: 1700000000,
  ...over,
});
const serve = (body: string | Uint8Array) => async () => new Response(body as BodyInit);

test("an official configuration is downloaded with its own file name", async () => {
  const urls: string[] = [];
  const config = await inputConfig("123", details(), async (url) => {
    urls.push(url);
    return new Response(vdf);
  });
  expect(urls).toEqual([ugc]);
  expect(config).toEqual({ id: "123", filename: "game_xboxone.vdf", time_updated: 1700000000, content: vdf });
});

test("files that are not official text configurations are refused", async () => {
  const refused = async (d: any, body: string | Uint8Array = vdf, id = "123") => {
    const error: any = await inputConfig(id, d, serve(body)).catch((e) => e);
    return error?.code;
  };
  expect(await refused(details({ consumer_appid: 1225570 }))).toBe("workshop_unavailable");
  expect(await refused(details({ file_url: "", hcontent_file: "99" }))).toBe("workshop_unavailable");
  expect(await refused(details({ file_url: "http://cloud-3.steamusercontent.com/x" }))).toBe("workshop_unavailable");
  expect(await refused(details({ file_url: "https://example.com/x" }))).toBe("workshop_unavailable");
  expect(await refused(details({ file_size: MAX_CONFIG_BYTES + 1 }))).toBe("workshop_unavailable");
  expect(await refused(details(), '"a"'.padEnd(MAX_CONFIG_BYTES + 1, " "))).toBe("workshop_unavailable");
  expect(await refused(details(), new Uint8Array([0x22, 0xff, 0x00]))).toBe("workshop_unavailable");
  expect(await refused(details({ result: 9 }))).toBe("workshop_unavailable");
  expect(await refused(details(), vdf, "12a")).toBe("invalid_request");
  expect(await refused(undefined)).toBe("workshop_unavailable");
});

test("text VDF allows comments and a byte order mark", () => {
  expect(textVdf(Buffer.from("﻿// made by Valve\n" + vdf))).toBe("// made by Valve\n" + vdf);
  expect(() => textVdf(Buffer.from("<html>"))).toThrow();
});

test("unsafe file names fall back to config.vdf", async () => {
  for (const filename of ["../..", ".hidden", "a/b/../../c$", ""]) {
    const config = await inputConfig("123", details({ filename }), serve(vdf));
    expect(config.filename).toBe("config.vdf");
  }
});
