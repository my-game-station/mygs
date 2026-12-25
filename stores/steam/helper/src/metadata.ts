// SPDX-License-Identifier: MIT
import { basename, join, isAbsolute, relative, sep } from "node:path";
import { lstatSync, realpathSync } from "node:fs";
import { SafeError, type Depot, type Install, type Platform } from "./storage";
export type AppInfo = Record<string, any>;
export const appId = (value: unknown): string => {
  if (
    typeof value !== "string" ||
    !/^\d{1,10}$/.test(value) ||
    Number(value) < 1 ||
    Number(value) > 0xffffffff
  )
    throw new SafeError("Invalid Steam app ID");
  return String(Number(value));
};
export function launchConfigs(info: AppInfo) {
  return Object.values(info.config?.launch || {}).filter(
    (x: any) => x && typeof x.executable === "string",
  ) as AppInfo[];
}
function supports(
  config: AppInfo | undefined,
  platform: Platform,
  arch: string,
  language: string,
) {
  const inList = (value: any, want: string) =>
    !value || String(value).split(",").includes(want);
  return (
    inList(config?.oslist, platform) &&
    inList(config?.osarch, arch) &&
    inList(config?.language, language) &&
    !Number(config?.lowviolence || 0)
  );
}
export function availableLanguages(
  info: AppInfo,
  platform: Platform,
  arch: string,
): string[] {
  const languages = new Set<string>();
  for (const entry of [
    ...Object.values(info.depots || {}),
    ...launchConfigs(info),
  ] as AppInfo[]) {
    if (
      !entry ||
      !supports(
        { ...entry.config, language: undefined },
        platform,
        arch,
        "english",
      )
    )
      continue;
    for (const language of String(entry.config?.language || "").split(","))
      if (/^[a-z0-9_]{2,32}$/.test(language)) languages.add(language);
  }
  for (const [language, details] of Object.entries(
    info.common?.supported_languages || {},
  ) as [string, any][])
    if (
      /^[a-z0-9_]{2,32}$/.test(language) &&
      details?.supported !== "0" &&
      details?.supported !== 0
    )
      languages.add(language);
  return [...languages].sort();
}
export function chooseDepotLanguage(
  info: AppInfo,
  platform: Platform,
  arch: string,
  requested: string,
): string {
  if (!/^[a-z0-9_]{2,32}$/.test(requested))
    throw new SafeError("Choose a supported Steam language");
  const available = availableLanguages(info, platform, arch);
  if (available.length && !available.includes(requested))
    throw new SafeError(
      `This game does not offer ${requested}. Choose a language in Game options: ${available.join(", ")}`,
      "language_unavailable",
    );
  return requested;
}
export function sharedDepotReferences(
  info: AppInfo,
  platform: Platform,
  language: string,
) {
  if (platform !== "windows") return [];
  const arch = preferredArch(info, platform);
  return (Object.entries(info.depots || {}) as [string, AppInfo][]).filter(
    ([id, depot]) =>
      /^\d+$/.test(id) &&
      Number(depot?.sharedinstall) === 1 &&
      depot.depotfromapp &&
      supports(depot.config, platform, arch, language),
  );
}
export async function resolveDepots(
  id: string,
  info: AppInfo,
  platform: Platform,
  arch: string,
  language: string,
  lookup: (id: string) => Promise<AppInfo>,
  seen = new Set<string>(),
  owned = new Set<string>(),
  includeShared = false,
  ownedDepots?: ReadonlySet<string>,
): Promise<Depot[]> {
  const result: Depot[] = [];
  for (const [depotId, depot] of Object.entries(info.depots || {}) as [
    string,
    any,
  ][]) {
    if (
      !/^\d+$/.test(depotId) ||
      !depot ||
      !supports(depot.config, platform, arch, language)
    )
      continue;
    // A depot named after another app that lists its own manifest (BioShock Remastered) is
    // granted with that app; one fetched from the other app needs this account's license.
    const granted = depot.depotfromapp && depot.manifests?.public;
    if (ownedDepots?.size && !granted && !ownedDepots.has(depotId)) continue;
    if (
      depot.dlcappid &&
      String(depot.dlcappid) !== id &&
      !owned.has(String(depot.dlcappid))
    )
      continue; // Optional DLC is not a base-game entitlement.
    if (!includeShared && Number(depot.sharedinstall || 0) === 1 && depot.depotfromapp)
      continue;
    let origin = id,
      entry = depot;
    // A depot that lists its own public manifest is fetched with this app, like Steam does;
    // depotfromapp is followed only when the manifest lives in the other app.
    while (entry.depotfromapp && !entry.manifests?.public) {
      origin = appId(String(entry.depotfromapp));
      const key = origin + ":" + depotId;
      if (seen.has(key))
        throw new SafeError("Steam shared depot reference is cyclic");
      seen.add(key);
      const shared = await lookup(origin);
      entry = shared.depots?.[depotId];
      if (!entry)
        throw new SafeError("Required shared depot metadata is unavailable");
    }
    const manifest = entry.manifests?.public;
    const manifestId = typeof manifest === "string" ? manifest : manifest?.gid;
    if (!manifestId) {
      if (origin !== id)
        throw new SafeError("Required shared depot has no public manifest");
      if (entry.encryptedmanifests?.public)
        throw new SafeError(
          "Steam depot requires an unsupported branch password",
        );
      continue;
    }
    if (!/^\d+$/.test(String(manifestId)))
      throw new SafeError("Invalid Steam depot manifest ID");
    result.push({
      appId: origin,
      depotId,
      manifestId: String(manifestId),
      size: Number(manifest?.size || 0),
    });
  }
  if (!result.length)
    throw new SafeError("No public depots support the selected platform");
  return result;
}
export function splitArguments(input: string): string[] {
  const result: string[] = [];
  let token = "",
    quote = "",
    started = false;
  for (let i = 0; i < input.length; i++) {
    const c = input[i];
    if (c === "\\" && input[i + 1] && input[i + 1] === quote) {
      token += input[++i];
      started = true;
    } else if (c === '"' || c === "'") {
      if (quote === c) quote = "";
      else if (!quote) quote = c;
      else token += c;
      started = true;
    } else if (/\s/.test(c) && !quote) {
      if (started) {
        result.push(token);
        token = "";
        started = false;
      }
    } else {
      token += c;
      started = true;
    }
  }
  if (quote)
    throw new SafeError("Steam launch arguments contain unmatched quotes");
  if (started) result.push(token);
  return result;
}
/** Exact native launch paths can be executable even when a publisher omits flag 32.
 * The installed platform and launch metadata, never the filename extension, decide.
 */
export function nativeLaunchExecutables(
  info: AppInfo,
  arch: string,
  language: string,
) {
  return new Set(
    launchConfigs(info)
      .filter(
        (entry) =>
          supports(entry.config, "linux", arch, language) &&
          (entry.config?.oslist ||
            !entry.executable.toLowerCase().endsWith(".exe")),
      )
      .map((entry) => entry.executable.replace(/\\/g, "/")),
  );
}
export function preferredArch(info: AppInfo, platform: Platform) {
  const launches = launchConfigs(info).filter(
    (c) =>
      !c.config?.oslist ||
      String(c.config.oslist).split(",").includes(platform),
  );
  return launches.length &&
    launches.every((c) => String(c.config?.osarch) === "32")
    ? "32"
    : "64";
}
const controllerDevices = {
  controller_xboxone: "xbox",
  controller_xbox360: "xbox_360",
  controller_ps4: "dualshock4",
  controller_ps5: "dualsense",
  controller_ps5_edge: "dualsense_edge",
  controller_switch_pro: "switch_pro",
  controller_generic: "generic",
  controller_steamcontroller_gordon: "steam_controller",
  controller_neptune: "steam_deck",
} as const;

function controllerMetadata(info: AppInfo) {
  const common = info.common;
  const category = common?.category;
  const checked = (value: unknown) => value === 1 || value === "1" || value === true;

  const level =
    common?.controller_support === "full" || checked(category?.category_28)
      ? "full"
      : common?.controller_support === "partial" || checked(category?.category_18)
        ? "partial"
        : undefined;
  const devices = new Set<string>();
  if (checked(category?.category_57) || checked(category?.category_58))
    devices.add("dualsense");
  if (checked(category?.category_55) || checked(category?.category_56))
    devices.add("dualshock4");

  // Keyed by the configuration's workshop file id.
  const details = Object.entries(info.config?.steamcontrollerconfigdetails ?? {}) as [string, AppInfo][];
  const configured_devices = new Set<string>();
  for (const [key, device] of Object.entries(controllerDevices)) {
    if (checked(common?.[key])) devices.add(device);
    if (details.some(([, entry]) => entry?.controller_type === key)) {
      configured_devices.add(device);
    }
  }
  const official_configs = details.flatMap(([id, entry]) => {
    const device = controllerDevices[entry?.controller_type as keyof typeof controllerDevices];
    return /^\d{1,20}$/.test(id) && device ? [{ device, id }] : [];
  });
  const manifest = info.config?.steaminputmanifestpath;
  const action_manifest = typeof manifest === "string" && manifest ? manifest : undefined;
  const template = Number(info.config?.steamcontrollertemplateindex);
  const template_index =
    info.config?.steamcontrollertemplateindex !== undefined && Number.isInteger(template) && template >= 0
      ? template
      : undefined;
  if (level || devices.size || configured_devices.size || action_manifest || template_index !== undefined)
    return {
      level,
      devices: [...devices],
      configured_devices: [...configured_devices],
      ...(action_manifest && { action_manifest }),
      ...(template_index !== undefined && { template_index }),
      ...(official_configs.length && { official_configs }),
    };
}

/** A launch entry that is a store link, not a program. The same rule as
 * `mygs_runners::is_launch_link`: a scheme of two or more characters and `://`, no `file:` or
 * `steam:`, no whitespace or control characters. */
export function isLaunchLink(value: string) {
  const match = /^([a-z][a-z0-9+.-]+):\/\/(.+)$/i.exec(value);
  return (
    !!match &&
    value.length <= 2048 &&
    !["file", "steam"].includes(match[1]!.toLowerCase()) &&
    !/[\s\p{Cc}]/u.test(value)
  );
}

export function toGame(id: string, info: AppInfo, installed?: Install) {
  if (installed?.shared) return undefined;
  const installedInfo = installed?.launchInfo || info;
  const configs = launchConfigs(installedInfo);
  const platform: Platform =
    installed?.platform ||
    (String(info.common?.oslist || "")
      .split(",")
      .includes("linux")
      ? "linux"
      : "windows");
  const arch = preferredArch(installedInfo, platform);
  const language = installed?.language || "english";
  const selected =
    configs.find(
      (c) =>
        supports(c.config, platform, arch, language) &&
        (!c.type || c.type === "default"),
    ) || configs.find((c) => supports(c.config, platform, arch, language));
  const prereqs: string[] = [];
  // Depot files flagged 256 are Steam install scripts, like `config.installscript`: the
  // host runs them before the first launch, so they do not block it.
  const installScripts = new Set<string>(
    (installed?.requiredPrerequisites || []).map((p) => p.replace(/\\/g, "/")),
  );
  if (installedInfo.config?.installscript)
    installScripts.add(
      String(installedInfo.config.installscript).replace(/\\/g, "/"),
    );
  if (installed?.externalChange) prereqs.push("steam_changed_installation");
  for (const [, depot] of sharedDepotReferences(installedInfo, platform, language))
    prereqs.push("steam_shared_app:" + String(depot.depotfromapp));
  if (info.common?.type?.toLowerCase() === "dlc") prereqs.push("base_game");
  const requiredRuntime = installedInfo.config?.steam_runtime;
  const recommendedRuntime =
    info.common?.steam_deck_compatibility?.configuration?.recommended_runtime;
  const game: any = {
    app_id: id,
    controllers: controllerMetadata(info),
    language,
    available_languages: availableLanguages(info, platform, arch),
    title: info.common?.name || `Steam ${id}`,
    installed: !!installed && !installed.pending,
    managed: !!installed,
    platform,
    install_size:
      installed?.depots.reduce((sum, d) => sum + d.size, 0) ||
      Object.entries(info.depots || {}).reduce(
        (sum, [key, value]: [string, any]) =>
          sum +
          (/^\d+$/.test(key) &&
          supports(value.config, platform, arch, language) &&
          !value.dlcappid
            ? Number(value.manifests?.public?.size || 0)
            : 0),
        0,
      ),
    available_version: String(info.depots?.branches?.public?.buildid || ""),
    cover_url: `https://cdn.cloudflare.steamstatic.com/steam/apps/${id}/library_600x900.jpg`,
    background_url: `https://cdn.cloudflare.steamstatic.com/steam/apps/${id}/library_hero.jpg`,
    launch_configs: configs,
    required_prerequisites: prereqs,
    install_scripts: [...installScripts],
    launch_readiness:
      installed && !installed.pending
        ? // Shared apps (Steamworks redistributables) are listed but never block.
          prereqs.some((p) => !p.startsWith("steam_shared_app:"))
          ? "requires_prerequisites"
          : "ready"
        : "uninstalled",
  };
  if (info.common?.description || info.extended?.description)
    game.description = String(
      info.common?.description || info.extended?.description,
    );
  if (requiredRuntime && String(requiredRuntime) !== "0")
    game.required_runtime = String(requiredRuntime);
  if (recommendedRuntime) game.recommended_runtime = String(recommendedRuntime);
  const safeLaunch = (value: string) =>
    !isAbsolute(value) &&
    !/^[a-z]:/i.test(value) &&
    !value.replace(/\\/g, "/").split("/").includes("..");
  if (installed && !installed.pending) {
    game.install_path = installed.installDir;
    game.version = installed.version;
    if (selected && platform === "windows" && isLaunchLink(selected.executable)) {
      // A store link (`steam2ea://`), opened by Proton's steam.exe as Steam does.
      let dir = false;
      try {
        dir =
          realpathSync(installed.installDir) === installed.installDir &&
          lstatSync(installed.installDir).isDirectory();
      } catch {}
      if (dir)
        game.launch = {
          executable: selected.executable,
          args: splitArguments(selected.arguments || ""),
          cwd: installed.installDir,
          env: { SteamAppId: id, SteamGameId: id },
        };
    } else if (
      selected &&
      safeLaunch(selected.executable) &&
      safeLaunch(selected.workingdir || "")
    ) {
      const executable = join(
        installed.installDir,
        selected.executable.replace(/\\/g, "/"),
      );
      const cwd = join(
        installed.installDir,
        (selected.workingdir || "").replace(/\\/g, "/"),
      );
      let valid = false;
      try {
        const base = realpathSync(installed.installDir),
          realExe = realpathSync(executable),
          realCwd = realpathSync(cwd);
        const inside = (value: string) => {
          const rel = relative(base, value);
          return (
            !isAbsolute(rel) && rel !== ".." && !rel.startsWith(".." + sep)
          );
        };
        const st = lstatSync(executable);
        valid =
          base === installed.installDir &&
          inside(realExe) &&
          inside(realCwd) &&
          st.isFile() &&
          lstatSync(cwd).isDirectory() &&
          (platform !== "linux" || !!(st.mode & 0o111));
      } catch {}
      if (valid) {
        game.executable = executable;
        game.launch = {
          executable,
          args: splitArguments(selected.arguments || ""),
          cwd: join(
            installed.installDir,
            (selected.workingdir || "").replace(/\\/g, "/"),
          ),
          env: { SteamAppId: id, SteamGameId: id },
        };
      }
    }
  }
  if (installed && !installed.pending && !game.launch) {
    game.launch_readiness = "requires_prerequisites";
    game.required_prerequisites.push("launch_configuration");
  }
  return game;
}
const escape = (s: string) =>
  s
    .replace(/\\/g, "\\\\")
    .replace(/"/g, '\\"')
    .replace(/[\r\n]/g, " ");
/** The Steam app's own manifest after MyGS applied its update: every key Steam wrote
 * stays (UserConfig, MountedConfig, SharedDepots, InstallScripts and keys MyGS does not know);
 * only the build, the state, the installed depots' manifests and sizes, the size on disk, the
 * update time and the update's byte counters change. */
export function updatedSteamManifest(
  current: Record<string, any>,
  build: string,
  size: number,
  depots: Depot[],
  now: number,
) {
  const state: Record<string, any> = { ...current };
  const set = (key: string, value: string) => {
    state[key] = value;
  };
  set("StateFlags", "4");
  set("buildid", build);
  set("SizeOnDisk", String(size));
  set("LastUpdated", String(now));
  for (const key of [
    "BytesToDownload",
    "BytesDownloaded",
    "BytesToStage",
    "BytesStaged",
    "UpdateResult",
    "ScheduledAutoUpdate",
  ])
    if (key in state) set(key, "0");
  if ("TargetBuildID" in state) set("TargetBuildID", build);
  const installed: Record<string, any> = { ...(state.InstalledDepots || {}) };
  for (const depot of depots)
    installed[depot.depotId] = {
      ...(installed[depot.depotId] || {}),
      manifest: depot.manifestId,
      size: String(depot.size),
    };
  state.InstalledDepots = installed;
  const write = (object: Record<string, any>, depth: number): string =>
    Object.entries(object)
      .map(([key, value]) => {
        const tabs = "\t".repeat(depth);
        return value && typeof value === "object"
          ? `${tabs}"${escape(key)}"\n${tabs}{\n${write(value, depth + 1)}${tabs}}\n`
          : `${tabs}"${escape(key)}"\t\t"${escape(String(value))}"\n`;
      })
      .join("");
  return `"AppState"\n{\n${write(state, 1)}}\n`;
}
export function steamManifest(
  id: string,
  name: string,
  folder: string,
  build: string,
  size: number,
  owner: string,
  depots: Depot[],
  language = "english",
  platform?: Platform,
  shared = false,
) {
  if (!/^[a-z0-9_]{2,32}$/.test(language))
    throw new SafeError("Steam manifest language is invalid");
  return `"AppState"\n{\n\t"appid"\t\t"${id}"\n\t"Universe"\t\t"1"\n\t"name"\t\t"${escape(name)}"\n\t"StateFlags"\t\t"4"\n${shared ? '\t"MyGSSharedApp"\t\t"1"\n' : ""}\t"installdir"\t\t"${escape(basename(folder))}"\n\t"buildid"\t\t"${escape(build)}"\n\t"SizeOnDisk"\t\t"${size}"\n\t"LastOwner"\t\t"${escape(owner)}"\n\t"AutoUpdateBehavior"\t\t"1"\n\t"InstalledDepots"\n\t{\n${depots.map((d) => `\t\t"${d.depotId}"\n\t\t{\n\t\t\t"manifest"\t\t"${d.manifestId}"\n\t\t\t"size"\t\t"${d.size}"\n\t\t}\n`).join("")}\t}\n\t"UserConfig"\n\t{\n\t\t"language"\t\t"${escape(language)}"${platform ? `\n\t\t"platform_override_source"\t\t"${platform}"\n\t\t"platform_override_dest"\t\t"linux"` : ""}\n\t}\n}\n`;
}
