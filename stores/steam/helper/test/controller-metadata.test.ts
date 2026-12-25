// SPDX-License-Identifier: MIT
import { expect, test } from "bun:test";
import { toGame } from "../src/metadata";

test("Portal 2 PICS advertises DualShock and DualSense in store categories", () => {
  const game = toGame("620", {
    common: {
      controller_support: "full",
      controllertagwizard: 1,
      category: { category_55: "1", category_56: 1, category_57: 1, category_58: 1, category_59: 1 },
    },
  });
  expect(game.controllers).toEqual({
    level: "full",
    devices: ["dualsense", "dualshock4"],
    configured_devices: [],
  });
});

test("Rocket League PICS names Steam Input layouts separately from advertised devices", () => {
  const types = [
    "controller_generic", "controller_ps4", "controller_steamcontroller_gordon",
    "controller_switch_pro", "controller_xbox360", "controller_xboxone", "controller_neptune",
    "controller_unknown",
  ];
  const game = toGame("252950", {
    common: { controller_support: "partial", category: { category_55: "1", category_57: "1" } },
    config: {
      steamcontrollerconfigdetails: Object.fromEntries(types.map((type, i) => [i, { controller_type: type }])),
    },
  });
  expect(game.controllers).toEqual({
    level: "partial",
    devices: ["dualsense", "dualshock4"],
    configured_devices: ["xbox", "xbox_360", "dualshock4", "switch_pro", "generic", "steam_controller", "steam_deck"],
    official_configs: [
      { device: "generic", id: "0" }, { device: "dualshock4", id: "1" }, { device: "steam_controller", id: "2" },
      { device: "switch_pro", id: "3" }, { device: "xbox_360", id: "4" }, { device: "xbox", id: "5" },
      { device: "steam_deck", id: "6" },
    ],
  });
});

test("the Steam Input manifest, template and official config ids reach the game", () => {
  const game = toGame("105600", {
    config: {
      steaminputmanifestpath: "controller/actions.vdf",
      steamcontrollertemplateindex: "1",
      steamcontrollerconfigdetails: {
        "1234567890": { controller_type: "controller_xboxone", enabled_branches: "public" },
        "not-an-id": { controller_type: "controller_ps5" },
        "42": { controller_type: "controller_unknown" },
      },
    },
  });
  expect(game.controllers).toEqual({
    level: undefined,
    devices: [],
    configured_devices: ["xbox", "dualsense"],
    action_manifest: "controller/actions.vdf",
    template_index: 1,
    official_configs: [{ device: "xbox", id: "1234567890" }],
  });
  expect(toGame("3", { config: { steamcontrollertemplateindex: "x" } }).controllers).toBeUndefined();
});

test("an explicit Xbox family is kept and unchecked flags and wizard alone report nothing", () => {
  expect(toGame("1", { common: { controller_xboxone: "1", controller_ps4: "0" } }).controllers.devices).toEqual(["xbox"]);
  expect(toGame("2", { common: { controllertagwizard: "1", category: { category_55: "0" } } }).controllers).toBeUndefined();
});
