package app.mygs.core.virtual

import app.mygs.core.virtual.Control.*
import java.util.UUID

/** One ready-made layout per kind, for a landscape phone: no two controls overlap and none sits under ☰ from 640 x 360 dp to 900 x 412 dp. Generated, never stored, never deleted. The K&M mouse area is the right half, under its clicks and scroll. */
fun defaults(): List<VirtualController> = listOf(
 VirtualController("default-xbox", Kind.XBOX.label, Kind.XBOX, pad(), GyroSetting()),
 VirtualController("default-ps5", Kind.PS5.label, Kind.PS5, pad() + Touchpad("touchpad", 0.50f, 0.30f, 120f), GyroSetting()),
 VirtualController("default-kbm", Kind.KEYBOARD_MOUSE.label, Kind.KEYBOARD_MOUSE, keyboardMouse(), GyroSetting()),
)

private fun pad() = listOf(
 Trigger("lt", 0.14f, 0.12f, 64f, side = Side.LEFT), Button("lb", 0.25f, 0.12f, 56f, send = Send.L1),
 Trigger("rt", 0.86f, 0.12f, 64f, side = Side.RIGHT), Button("rb", 0.75f, 0.12f, 56f, send = Send.R1),
 Button("view", 0.36f, 0.10f, 48f, send = Send.SELECT), Button("menu", 0.64f, 0.10f, 48f, send = Send.START),
 Stick("left-stick", 0.14f, 0.46f, 120f, side = Side.LEFT), DPad("dpad", 0.30f, 0.82f, 112f),
 Stick("right-stick", 0.66f, 0.78f, 112f, side = Side.RIGHT),
 Button("south", 0.88f, 0.74f, 56f, send = Send.SOUTH), Button("east", 0.96f, 0.56f, 56f, send = Send.EAST),
 Button("west", 0.80f, 0.56f, 56f, send = Send.WEST), Button("north", 0.88f, 0.38f, 56f, send = Send.NORTH),
)

private fun keyboardMouse() = listOf(
 Key("esc", 0.06f, 0.26f, 56f, evdev = 1, label = "Esc"), Key("shift", 0.06f, 0.45f, 56f, evdev = 42, label = "Shift"),
 Key("r", 0.32f, 0.25f, 56f, evdev = 19, label = "R"), Key("e", 0.32f, 0.45f, 56f, evdev = 18, label = "E"),
 StickKeys("wasd", 0.15f, 0.75f, 140f), Key("space", 0.40f, 0.85f, 56f, evdev = 57, label = "Space"),
 MouseArea("mouse", 0.75f, 0.50f, width = 0.5f, height = 1f), Scroll("scroll", 0.94f, 0.50f, 64f),
 Click("left-click", 0.83f, 0.80f, 64f, button = 0), Click("right-click", 0.94f, 0.80f, 64f, button = 1),
)

/** What New starts from: a kind's ready-made layout, or Motion only (a PS5 holding only the phone's sensors, see [VirtualController]). */
enum class Template(val label: String) { XBOX("Xbox"), PS5("PlayStation 5"), KEYBOARD_MOUSE("Keyboard & mouse"), MOTION("Motion only") }

/** A new controller named [name], copied from [t]'s starting layout under a fresh id. */
fun newController(t: Template, name: String, id: String = UUID.randomUUID().toString()): VirtualController {
 val all = defaults()
 return when (t) {
  Template.XBOX -> all[0]; Template.PS5 -> all[1]; Template.KEYBOARD_MOUSE -> all[2]
  Template.MOTION -> all[1].copy(controls = listOf(Gyro("gyro", 0.3f, 0.5f), Accelerometer("accelerometer", 0.5f, 0.5f), Vibration("vibration", 0.7f, 0.5f)), gyro = GyroSetting(GyroMode.MOTION))
 }.copy(id = id, name = name)
}
