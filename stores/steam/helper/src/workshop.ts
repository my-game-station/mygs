// SPDX-License-Identifier: MIT
// One official Steam Input configuration: a workshop file published under app 241100
// with a direct file_url. Depot-only items (hcontent_file alone) are not downloaded here.
import { SafeError } from "./errors";

/** The app official Steam Input configurations are published under. */
export const CONFIGS_APP = 241100;
export const MAX_CONFIG_BYTES = 1024 * 1024;
const TIMEOUT_MS = 30_000;

export interface InputConfig {
  id: string;
  filename: string;
  time_updated: number;
  content: string;
}

const unavailable = () =>
  new SafeError("This Steam Input configuration cannot be downloaded", "workshop_unavailable");

/** Validates `details` (one PublishedFile.GetDetails item) and downloads its file. */
export async function inputConfig(
  id: string,
  details: any,
  download: (url: string, signal: AbortSignal) => Promise<Response> = (url, signal) =>
    fetch(url, { signal, redirect: "error" }),
  signal?: AbortSignal,
): Promise<InputConfig> {
  if (!/^\d{1,20}$/.test(id)) throw new SafeError("Invalid Steam Input configuration", "invalid_request");
  if (!details || String(details.publishedfileid) !== id || Number(details.result ?? 1) !== 1)
    throw unavailable();
  if (Number(details.consumer_appid) !== CONFIGS_APP) throw unavailable();
  const size = Number(details.file_size ?? 0);
  if (!Number.isFinite(size) || size > MAX_CONFIG_BYTES) throw unavailable();
  let url: URL;
  try {
    url = new URL(String(details.file_url ?? ""));
  } catch {
    throw unavailable();
  }
  if (url.protocol !== "https:" || !/(^|\.)steamusercontent\.com$/i.test(url.hostname)) throw unavailable();
  const filename = safeName(details.filename);
  const timeout = AbortSignal.timeout(TIMEOUT_MS);
  const response = await download(url.href, signal ? AbortSignal.any([signal, timeout]) : timeout).catch(() => {
    throw new SafeError("Steam Input configuration download failed", "network_error");
  });
  if (!response.ok || !response.body) throw new SafeError("Steam Input configuration download failed", "network_error");
  const bytes = await capped(response.body, MAX_CONFIG_BYTES);
  return { id, filename, time_updated: Number(details.time_updated) || 0, content: textVdf(bytes) };
}

/** The file's own base name, or `config.vdf`. */
function safeName(value: unknown) {
  const name = String(value ?? "").split(/[\\/]/).pop() ?? "";
  return /^[A-Za-z0-9._ -]{1,128}$/.test(name) && !name.startsWith(".") ? name : "config.vdf";
}

async function capped(body: ReadableStream<Uint8Array>, limit: number) {
  const chunks: Uint8Array[] = [];
  let total = 0;
  for await (const chunk of body as any as AsyncIterable<Uint8Array>) {
    total += chunk.length;
    if (total > limit) throw unavailable();
    chunks.push(chunk);
  }
  return Buffer.concat(chunks);
}

/** UTF-8 text VDF: no NUL bytes, and its first token is a quoted key. */
export function textVdf(bytes: Uint8Array) {
  let text: string;
  try {
    text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    throw unavailable();
  }
  text = text.replace(/^﻿/, "");
  if (text.includes("\0") || !/^\s*(\/\/[^\n]*\n\s*)*"/.test(text)) throw unavailable();
  return text;
}
