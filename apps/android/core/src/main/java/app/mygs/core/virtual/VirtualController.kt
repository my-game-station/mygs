package app.mygs.core.virtual

import app.mygs.receiver.ControllerType
import app.mygs.receiver.PadBit

/** What a virtual controller acts as. A new kind is a new entry here and an emulated output on the host. */
enum class Kind(val type: ControllerType?, val label: String) {
 XBOX(ControllerType.XBOX, "Xbox"), PS5(ControllerType.DUALSENSE, "PlayStation 5"), KEYBOARD_MOUSE(null, "Keyboard & mouse")
}

/** A controller button, as the host's pad bit, with its name on Xbox and on PlayStation. */
enum class Send(val bit: Int, private val xbox: String, private val playstation: String) {
 SOUTH(PadBit.SOUTH, "A", "Cross"), EAST(PadBit.EAST, "B", "Circle"), WEST(PadBit.WEST, "X", "Square"), NORTH(PadBit.NORTH, "Y", "Triangle"),
 L1(PadBit.L1, "LB", "L1"), R1(PadBit.R1, "RB", "R1"), L2(PadBit.L2, "LT", "L2"), R2(PadBit.R2, "RT", "R2"),
 SELECT(PadBit.SELECT, "View", "Create"), START(PadBit.START, "Menu", "Options"), GUIDE(PadBit.GUIDE, "Xbox", "PS"),
 L3(PadBit.L3, "LS", "L3"), R3(PadBit.R3, "RS", "R3"), TOUCHPAD(PadBit.TOUCHPAD, "Touchpad", "Touchpad"), MISC(PadBit.MISC, "Share", "Mute"),
 UP(PadBit.UP, "Up", "Up"), DOWN(PadBit.DOWN, "Down", "Down"), LEFT(PadBit.LEFT, "Left", "Left"), RIGHT(PadBit.RIGHT, "Right", "Right");
 fun label(kind: Kind) = if (kind == Kind.PS5) playstation else xbox
}

enum class Side { LEFT, RIGHT }

/** A new control's opacity. A stored control keeps its own. */
const val DEFAULT_OPACITY = 0.45f

/** Auto-fire: a held auto-fire button is pressed for this long, then released for this long (10 presses a second). */
const val AUTO_FIRE_HALF_MS = 50L
/** Whether an auto-fire button held for [heldMs] is pressed now: pressed from the first moment, then every [AUTO_FIRE_HALF_MS] it flips. */
fun autoFirePressed(heldMs: Long) = (heldMs.coerceAtLeast(0L) / AUTO_FIRE_HALF_MS) % 2 == 0L

/** One control on a layout. [x], [y]: the centre as fractions of the screen; [size] in dp; [tick]: vibrate on press. */
sealed interface Control {
 val id: String; val x: Float; val y: Float; val size: Float; val opacity: Float; val tick: Boolean

 data class Button(override val id: String, override val x: Float, override val y: Float, override val size: Float = 72f, override val opacity: Float = DEFAULT_OPACITY, override val tick: Boolean = true, val send: Send, val autoFire: Boolean = false) : Control
 data class Stick(override val id: String, override val x: Float, override val y: Float, override val size: Float = 72f, override val opacity: Float = DEFAULT_OPACITY, override val tick: Boolean = true, val side: Side, val floating: Boolean = true) : Control
 data class DPad(override val id: String, override val x: Float, override val y: Float, override val size: Float = 72f, override val opacity: Float = DEFAULT_OPACITY, override val tick: Boolean = true) : Control
 data class Trigger(override val id: String, override val x: Float, override val y: Float, override val size: Float = 72f, override val opacity: Float = DEFAULT_OPACITY, override val tick: Boolean = true, val side: Side) : Control
 data class Touchpad(override val id: String, override val x: Float, override val y: Float, override val size: Float = 72f, override val opacity: Float = DEFAULT_OPACITY, override val tick: Boolean = false) : Control
 data class Key(override val id: String, override val x: Float, override val y: Float, override val size: Float = 72f, override val opacity: Float = DEFAULT_OPACITY, override val tick: Boolean = true, val evdev: Int, val label: String) : Control
 /** Four keys from one stick; WASD by default (evdev codes). */
 data class StickKeys(override val id: String, override val x: Float, override val y: Float, override val size: Float = 72f, override val opacity: Float = DEFAULT_OPACITY, override val tick: Boolean = true, val up: Int = 17, val left: Int = 30, val down: Int = 31, val right: Int = 32) : Control
 /** A swipe region that moves the mouse: [width], [height] are fractions of the screen ([size] is unused). Other controls draw above it. */
 data class MouseArea(override val id: String, override val x: Float, override val y: Float, override val size: Float = 72f, override val opacity: Float = DEFAULT_OPACITY, override val tick: Boolean = false, val gain: Float = 1f, val width: Float = 0.5f, val height: Float = 1f) : Control
 /** [button]: 0 left, 1 right, 2 middle. */
 data class Click(override val id: String, override val x: Float, override val y: Float, override val size: Float = 72f, override val opacity: Float = DEFAULT_OPACITY, override val tick: Boolean = true, val button: Int) : Control
 data class Scroll(override val id: String, override val x: Float, override val y: Float, override val size: Float = 72f, override val opacity: Float = DEFAULT_OPACITY, override val tick: Boolean = false) : Control
 data class Gyro(override val id: String, override val x: Float, override val y: Float, override val size: Float = 72f, override val opacity: Float = DEFAULT_OPACITY, override val tick: Boolean = false) : Control
 data class Accelerometer(override val id: String, override val x: Float, override val y: Float, override val size: Float = 72f, override val opacity: Float = DEFAULT_OPACITY, override val tick: Boolean = false) : Control
 data class Vibration(override val id: String, override val x: Float, override val y: Float, override val size: Float = 72f, override val opacity: Float = DEFAULT_OPACITY, override val tick: Boolean = false) : Control
}

/** The same control centred at [x], [y] (fractions of the screen). */
fun Control.moved(x: Float, y: Float): Control = with(x = x, y = y)

/** The same control with the given common fields changed. */
fun Control.with(x: Float = this.x, y: Float = this.y, size: Float = this.size, opacity: Float = this.opacity, tick: Boolean = this.tick): Control = when (this) {
 is Control.Button -> copy(x = x, y = y, size = size, opacity = opacity, tick = tick); is Control.Stick -> copy(x = x, y = y, size = size, opacity = opacity, tick = tick)
 is Control.DPad -> copy(x = x, y = y, size = size, opacity = opacity, tick = tick); is Control.Trigger -> copy(x = x, y = y, size = size, opacity = opacity, tick = tick)
 is Control.Touchpad -> copy(x = x, y = y, size = size, opacity = opacity, tick = tick); is Control.Key -> copy(x = x, y = y, size = size, opacity = opacity, tick = tick)
 is Control.StickKeys -> copy(x = x, y = y, size = size, opacity = opacity, tick = tick); is Control.MouseArea -> copy(x = x, y = y, size = size, opacity = opacity, tick = tick)
 is Control.Click -> copy(x = x, y = y, size = size, opacity = opacity, tick = tick); is Control.Scroll -> copy(x = x, y = y, size = size, opacity = opacity, tick = tick)
 is Control.Gyro -> copy(x = x, y = y, size = size, opacity = opacity, tick = tick); is Control.Accelerometer -> copy(x = x, y = y, size = size, opacity = opacity, tick = tick)
 is Control.Vibration -> copy(x = x, y = y, size = size, opacity = opacity, tick = tick)
}

private fun Control.isKeyboardOrMouse() = this is Control.Key || this is Control.StickKeys || this is Control.MouseArea || this is Control.Click || this is Control.Scroll

enum class GyroMode { OFF, MOTION, STICK, MOUSE }
enum class Activation { ALWAYS, TOUCHING, HOLDING }
/** [holdControl]: the control id that activates the gyro when [active] is HOLDING. */
data class GyroSetting(val mode: GyroMode = GyroMode.OFF, val sensitivity: Float = 1f, val active: Activation = Activation.ALWAYS, val holdControl: String? = null)

/**
 * A named on-screen layout acting as one [kind] of controller. A sensors-only one is kind PS5 holding
 * only Gyro, Accelerometer and Vibration: the host passes motion to a game only through a DualSense.
 */
data class VirtualController(val id: String, val name: String, val kind: Kind, val controls: List<Control>, val gyro: GyroSetting) {
 /** Gyro set to Mouse moves the host's mouse, so it counts. */
 fun hasKeyboardOrMouse() = gyro.mode == GyroMode.MOUSE || controls.any { it.isKeyboardOrMouse() }
 /** It holds an auto-fire button: its input is rebuilt on every input tick, not only on touches. */
 fun hasAutoFire() = controls.any { it is Control.Button && it.autoFire }
 /** For joining a game: keyboard and mouse never reach a game from a join, nor a gyro that moves the mouse. */
 fun forJoin() = copy(controls = controls.filterNot { it.isKeyboardOrMouse() }, gyro = if (gyro.mode == GyroMode.MOUSE) gyro.copy(mode = GyroMode.OFF) else gyro)
}

/** Whether [this] sends the phone's gyro and acceleration as DualSense motion: only a PS5 carries motion to the host. */
fun VirtualController.sendsMotion() = kind == Kind.PS5 && (gyro.mode == GyroMode.MOTION || controls.any { it is Control.Gyro || it is Control.Accelerometer })

/**
 * Where [c] sits on a screen of [widthDp] x [heightDp], shifted to stay fully on screen. A mouse area is its
 * fractions of the screen; every other control a square of its dp size, at most 40% of the short side.
 */
fun place(c: Control, widthDp: Float, heightDp: Float): RectDp {
 val w: Float; val h: Float
 if (c is Control.MouseArea) { w = (c.width * widthDp).coerceIn(0f, widthDp); h = (c.height * heightDp).coerceIn(0f, heightDp) }
 else { w = minOf(c.size, minOf(widthDp, heightDp) * 0.4f); h = w }
 val left = (c.x * widthDp - w / 2).coerceIn(0f, widthDp - w)
 val top = (c.y * heightDp - h / 2).coerceIn(0f, heightDp - h)
 return RectDp(left, top, left + w, top + h)
}
