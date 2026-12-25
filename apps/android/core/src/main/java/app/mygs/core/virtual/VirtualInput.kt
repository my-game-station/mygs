package app.mygs.core.virtual

import android.os.SystemClock
import app.mygs.receiver.PadBit
import app.mygs.receiver.PadState
import app.mygs.receiver.TouchPoint
import app.mygs.receiver.VirtualPad
import kotlin.math.hypot

/** Where a virtual controller's input goes. [pad] gets the same [VirtualPad] after every change; the rest only edges and deltas. */
interface VirtualOut {
 fun pad(p: VirtualPad); fun key(evdev: Int, down: Boolean); fun mouse(dx: Int, dy: Int); fun scroll(dx: Int, dy: Int)
 /** Held mouse buttons: bit 0 left, 1 right, 2 middle. */
 fun clicks(bits: Int)
 /** A press on a control that asks for a vibration tick. */
 fun tick()
}

/**
 * Finger touches on [vc]'s controls, and phone motion, as controller, keyboard and mouse input. Positions are dp on
 * [screen]; a pointer belongs to the control it first touched until it lifts. Sticks are -1..1 with +Y down, as the host takes them.
 *
 * Threading: every call runs on one thread, inside the same lock `InputCapture.snapshot()` takes (`synchronized(capture)`),
 * because each call rebuilds the shared [VirtualPad] in place. ACTION_CANCEL and focus loss call [releaseAll].
 * [nowNs] is the clock motion timestamps use (SensorEvent: elapsed realtime).
 */
class VirtualInput(private val vc: VirtualController, private val screen: SizeDp, private val out: VirtualOut, private val nowNs: () -> Long = SystemClock::elapsedRealtimeNanos) {
 companion object {
  /** The top bar's height: a touch there never starts a floating stick. */
  const val TOP_BAR_DP = 34f
  /** Mouse counts per radian turned in gyro MOUSE mode, before sensitivity. */
  const val GYRO_MOUSE_SCALE = 1000f
  /** The longest gap between motion samples counted as turning; a longer one is a pause. */
  const val GYRO_MAX_DT_S = 0.05f
  /** A motion sample older than this is not applied to the stick or pad. */
  const val GYRO_STALE_NS = 100_000_000L
  /** Finger travel for one scroll step. */
  const val SCROLL_STEP_DP = 16f
  /** How far a d-pad touch goes from its centre, as a fraction of its half size, before a direction counts. */
  const val DPAD_DEAD = 0.35f
 }

 /** [cx], [cy]: the centre a stick, d-pad or stick keys measures from (for a trigger, where the finger landed). */
 private class Touch(val c: Control?, val rect: RectDp?, val cx: Float, val cy: Float, var x: Float, var y: Float, val downNs: Long) { var rx = 0f; var ry = 0f }

 private val pad = VirtualPad()
 private val touches = LinkedHashMap<Int, Touch>()
 private val keys = mutableSetOf<Int>()
 private var clickBits = 0
 private var gyro: FloatArray? = null; private var accel: FloatArray? = null; private var motionNs = 0L
 private var gyroRx = 0f; private var gyroRy = 0f

 fun down(pointer: Int, xDp: Float, yDp: Float) {
  val hit = hit(xDp, yDp)
  val c = hit?.first; val r = hit?.second
  val centred = c is Control.DPad || c is Control.StickKeys || (c is Control.Stick && !c.floating)
  val at = nowNs()
  touches[pointer] = if (r != null && centred) Touch(c, r, (r.left + r.right) / 2, (r.top + r.bottom) / 2, xDp, yDp, at) else Touch(c, r, xDp, yDp, xDp, yDp, at)
  if (c?.tick == true) out.tick()
  apply()
 }

 fun move(pointer: Int, xDp: Float, yDp: Float) {
  val t = touches[pointer] ?: return
  when (val c = t.c) {
   is Control.MouseArea -> {
    val dx = (xDp - t.x) * c.gain + t.rx; val dy = (yDp - t.y) * c.gain + t.ry
    val ix = dx.toInt(); val iy = dy.toInt(); t.rx = dx - ix; t.ry = dy - iy
    if (ix != 0 || iy != 0) out.mouse(ix, iy)
   }
   // Content follows the finger: a drag down is a wheel turn up (positive, as Android's scroll axes).
   is Control.Scroll -> {
    val sx = -(xDp - t.x) / SCROLL_STEP_DP + t.rx; val sy = (yDp - t.y) / SCROLL_STEP_DP + t.ry
    val ix = sx.toInt(); val iy = sy.toInt(); t.rx = sx - ix; t.ry = sy - iy
    if (ix != 0 || iy != 0) out.scroll(ix, iy)
   }
   else -> {}
  }
  t.x = xDp; t.y = yDp
  apply()
 }

 fun up(pointer: Int) { if (touches.remove(pointer) != null) apply() }

 /** One phone motion sample: gyro rad/s and accel m/s² in the controller frame (pitch about X, yaw about Y). */
 fun motion(gyro: FloatArray, accel: FloatArray, tNs: Long) {
  val prev = motionNs
  this.gyro = gyro.copyOf(); this.accel = accel.copyOf(); motionNs = tNs
  when (vc.gyro.mode) {
   GyroMode.MOUSE -> if (gyroActive()) {
    val dt = if (prev == 0L) 0f else ((tNs - prev) / 1e9f).coerceIn(0f, GYRO_MAX_DT_S)
    val s = vc.gyro.sensitivity * GYRO_MOUSE_SCALE * dt
    val dx = -gyro[1] * s + gyroRx; val dy = -gyro[0] * s + gyroRy
    val ix = dx.toInt(); val iy = dy.toInt(); gyroRx = dx - ix; gyroRy = dy - iy
    if (ix != 0 || iy != 0) out.mouse(ix, iy)
   }
   GyroMode.STICK -> apply()
   else -> if (vc.sendsMotion()) apply()
  }
 }

 /** Where the stick on [side] held by a finger measures from, in dp, written to [into] (x, y); false when none is held. */
 fun stickCentre(side: Side, into: FloatArray): Boolean {
  for (t in touches.values) { val c = t.c; if (c is Control.Stick && c.side == side) { into[0] = t.cx; into[1] = t.cy; return true } }
  return false
 }

 /** Rebuilds the pad as it stands now: a motion sample that went stale stops counting without a new touch or sample. */
 fun refresh() = apply()

 /** Lifts every finger: keys up, mouse buttons released, the pad neutral. */
 fun releaseAll() { touches.clear(); gyro = null; accel = null; motionNs = 0L; gyroRx = 0f; gyroRy = 0f; apply() }

 /** The control under a new touch: any control above a mouse area, then a mouse area, then a free floating stick's half of the screen. */
 private fun hit(x: Float, y: Float): Pair<Control, RectDp>? {
  val held = touches.values.mapNotNull { it.c as? Control.Stick }
  val placed = vc.controls.filterNot { it is Control.Stick && it in held }.map { it to place(it, screen.width, screen.height) }
  fun inside(r: RectDp) = x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
  return placed.lastOrNull { it.first !is Control.MouseArea && inside(it.second) }
   ?: placed.lastOrNull { it.first is Control.MouseArea && inside(it.second) }
   ?: placed.firstOrNull { (c, _) -> c is Control.Stick && c.floating && y >= TOP_BAR_DP && (x < screen.width / 2) == (c.side == Side.LEFT) }
 }

 private fun gyroActive() = when (vc.gyro.active) {
  Activation.ALWAYS -> true
  Activation.TOUCHING -> touches.isNotEmpty()
  Activation.HOLDING -> touches.values.any { it.c != null && it.c.id == vc.gyro.holdControl }
 }

 /** The offset from the touch's centre in half sizes, clamped to the unit circle. */
 private fun deflection(t: Touch): FloatArray {
  val half = (t.rect!!.right - t.rect.left) / 2
  var dx = (t.x - t.cx) / half; var dy = (t.y - t.cy) / half
  val len = hypot(dx, dy); if (len > 1f) { dx /= len; dy /= len }
  return floatArrayOf(dx, dy)
 }

 /** Rebuilds the pad from every held touch and the gyro, then sends key and click edges and the pad. */
 private fun apply() {
  pad.neutral()
  val wantKeys = mutableSetOf<Int>(); var wantClicks = 0; val points = mutableListOf<TouchPoint>()
  for (t in touches.values) when (val c = t.c) {
   is Control.Button -> if (!c.autoFire || autoFirePressed((nowNs() - t.downNs) / 1_000_000)) pad.buttons = pad.buttons or (1 shl c.send.bit)
   is Control.Stick -> deflection(t).copyInto(if (c.side == Side.LEFT) pad.leftStick else pad.rightStick)
   is Control.DPad -> {
    val half = (t.rect!!.right - t.rect.left) / 2
    pad.dpad[0] = step((t.x - t.cx) / half); pad.dpad[1] = step((t.y - t.cy) / half)
   }
   is Control.Trigger -> {
    val i = if (c.side == Side.LEFT) 0 else 1
    pad.triggers[i] = ((t.y - t.cy) / (t.rect!!.bottom - t.rect.top)).coerceIn(0f, 1f)
    if (pad.triggers[i] > PadState.TRIGGER_PRESSED) pad.buttons = pad.buttons or (1 shl (PadBit.L2 + i))
   }
   is Control.Touchpad -> { val r = t.rect!!; points += TouchPoint(((t.x - r.left) / (r.right - r.left)).coerceIn(0f, 1f), ((t.y - r.top) / (r.bottom - r.top)).coerceIn(0f, 1f)) }
   is Control.Key -> wantKeys += c.evdev
   is Control.StickKeys -> {
    val (dx, dy) = deflection(t)
    if (dy < -0.5f) wantKeys += c.up; if (dy > 0.5f) wantKeys += c.down
    if (dx < -0.5f) wantKeys += c.left; if (dx > 0.5f) wantKeys += c.right
   }
   is Control.Click -> wantClicks = wantClicks or (1 shl c.button)
   else -> {}
  }
  pad.touchpad = points
  val g = gyro
  if (g != null && nowNs() - motionNs <= GYRO_STALE_NS && gyroActive()) when (vc.gyro.mode) {
   GyroMode.STICK -> {
    val s = vc.gyro.sensitivity
    pad.rightStick[0] = (pad.rightStick[0] - g[1] * s).coerceIn(-1f, 1f)
    pad.rightStick[1] = (pad.rightStick[1] - g[0] * s).coerceIn(-1f, 1f)
   }
   GyroMode.MOUSE -> {}
   else -> if (vc.sendsMotion()) { pad.gyro = g; pad.acceleration = accel; pad.motionTimestampNs = motionNs }
  }
  for (k in keys - wantKeys) out.key(k, false)
  for (k in wantKeys - keys) out.key(k, true)
  keys.clear(); keys += wantKeys
  if (wantClicks != clickBits) { clickBits = wantClicks; out.clicks(wantClicks) }
  out.pad(pad)
 }

 private fun step(v: Float) = if (v > DPAD_DEAD) 1 else if (v < -DPAD_DEAD) -1 else 0
}
