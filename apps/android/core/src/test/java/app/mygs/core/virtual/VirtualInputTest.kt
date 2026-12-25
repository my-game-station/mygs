package app.mygs.core.virtual

import app.mygs.receiver.PadBit
import app.mygs.receiver.VirtualPad
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class VirtualInputTest {
 private class Out : VirtualOut {
  var pad: VirtualPad? = null; var pads = 0; val keys = mutableListOf<Pair<Int, Boolean>>(); val mice = mutableListOf<Pair<Int, Int>>()
  val scrolls = mutableListOf<Pair<Int, Int>>(); val clicks = mutableListOf<Int>(); var ticks = 0
  override fun pad(p: VirtualPad) { pad?.let { assertSame(it, p) }; pad = p; pads++ }
  override fun key(evdev: Int, down: Boolean) { keys += evdev to down }
  override fun mouse(dx: Int, dy: Int) { mice += dx to dy }
  override fun scroll(dx: Int, dy: Int) { scrolls += dx to dy }
  override fun clicks(bits: Int) { clicks += bits }
  override fun tick() { ticks++ }
 }
 // 800 x 360 dp; a 72 dp control at (0.1, 0.3) sits at 44..116 x 72..144, centre (80, 108).
 private val screen = SizeDp(800f, 360f)
 private fun input(vararg c: Control, gyro: GyroSetting = GyroSetting(), kind: Kind = Kind.XBOX, now: () -> Long = { 0L }) = Out().let { VirtualInput(VirtualController("v", "V", kind, c.toList(), gyro), screen, it, now) to it }
 private val e = 1e-4f

 @Test fun floating_stick_centres_on_first_touch() {
  val (vi, out) = input(Control.Stick("l", 0.2f, 0.7f, side = Side.LEFT))
  vi.down(1, 100f, 200f)
  assertEquals(0f, out.pad!!.leftStick[0], e); assertEquals(0f, out.pad!!.leftStick[1], e)
  vi.move(1, 136f, 200f); assertEquals(1f, out.pad!!.leftStick[0], e)
  vi.move(1, 100f, 182f); assertEquals(0f, out.pad!!.leftStick[0], e); assertEquals(-0.5f, out.pad!!.leftStick[1], e)
  vi.move(1, 200f, 300f); assertEquals(0.7071f, out.pad!!.leftStick[0], 1e-3f); assertEquals(0.7071f, out.pad!!.leftStick[1], 1e-3f)
  vi.up(1); assertEquals(0f, out.pad!!.leftStick[0], e)
  // The top bar and the other half do not start it.
  vi.down(2, 100f, 20f); vi.move(2, 136f, 20f); assertEquals(0f, out.pad!!.leftStick[0], e); vi.up(2)
  vi.down(3, 500f, 200f); vi.move(3, 536f, 200f); assertEquals(0f, out.pad!!.leftStick[0], e)
 }

 @Test fun trigger_is_analog() {
  val (vi, out) = input(Control.Trigger("lt", 0.1f, 0.3f, side = Side.LEFT))
  vi.down(1, 80f, 90f); assertEquals(0f, out.pad!!.triggers[0], e)
  vi.move(1, 80f, 126f); assertEquals(0.5f, out.pad!!.triggers[0], e); assertTrue(out.pad!!.buttons and (1 shl PadBit.L2) != 0)
  vi.move(1, 80f, 300f); assertEquals(1f, out.pad!!.triggers[0], e)
  vi.move(1, 80f, 50f); assertEquals(0f, out.pad!!.triggers[0], e); assertEquals(0, out.pad!!.buttons)
  vi.up(1); assertEquals(0f, out.pad!!.triggers[0], e)
 }

 @Test fun stick_keys_press_w_when_pushed_up() {
  val (vi, out) = input(Control.StickKeys("wasd", 0.1f, 0.3f))
  vi.down(1, 80f, 108f); assertEquals(emptyList<Pair<Int, Boolean>>(), out.keys)
  vi.move(1, 80f, 108f - 0.4f * 36f); assertEquals(emptyList<Pair<Int, Boolean>>(), out.keys)
  vi.move(1, 80f, 108f - 0.6f * 36f); vi.move(1, 80f, 60f); assertEquals(listOf(17 to true), out.keys)
  vi.move(1, 80f + 30f, 60f); assertEquals(listOf(17 to true, 32 to true), out.keys)
  vi.up(1); assertEquals(setOf(17 to false, 32 to false), out.keys.drop(2).toSet())
 }

 @Test fun mouse_area_moves_mouse() {
  val (vi, out) = input(Control.MouseArea("m", 0.75f, 0.5f, gain = 2f), Control.Button("a", 0.75f, 0.5f, send = Send.SOUTH))
  vi.down(1, 500f, 100f); vi.move(1, 510f, 105f); vi.move(1, 510.25f, 105f); vi.move(1, 510.5f, 105f)
  assertEquals(listOf(20 to 10, 1 to 0), out.mice)
  // A control drawn above the area takes its touch.
  vi.down(2, 600f, 180f); vi.move(2, 620f, 180f)
  assertEquals(2, out.mice.size); assertEquals(1 shl PadBit.SOUTH, out.pad!!.buttons)
 }

 @Test fun gyro_stick_only_while_touching() {
  val (vi, out) = input(Control.Button("a", 0.9f, 0.9f, send = Send.SOUTH), gyro = GyroSetting(GyroMode.STICK, 0.5f, Activation.TOUCHING))
  val accel = floatArrayOf(0f, 9.8f, 0f)
  vi.motion(floatArrayOf(0f, 1f, 0f), accel, 1L)
  assertEquals(0f, out.pad?.rightStick?.get(0) ?: 0f, e)
  vi.down(1, 300f, 200f); vi.motion(floatArrayOf(1f, 1f, 0f), accel, 2L)
  assertEquals(-0.5f, out.pad!!.rightStick[0], e); assertEquals(-0.5f, out.pad!!.rightStick[1], e); assertNull(out.pad!!.gyro)
  vi.motion(floatArrayOf(0f, 9f, 0f), accel, 3L); assertEquals(-1f, out.pad!!.rightStick[0], e)
  vi.up(1); assertEquals(0f, out.pad!!.rightStick[0], e)
 }

 @Test fun gyro_mouse_and_motion_modes() {
  // 10 ms at -0.5, 0.25 rad/s: the first sample only sets the time.
  val (mouse, mOut) = input(gyro = GyroSetting(GyroMode.MOUSE, 2f))
  mouse.motion(floatArrayOf(-0.5f, 0.25f, 0f), FloatArray(3), 1_000_000_000L); assertTrue(mOut.mice.isEmpty())
  mouse.motion(floatArrayOf(-0.5f, 0.25f, 0f), FloatArray(3), 1_010_000_000L)
  assertEquals(listOf((-0.25f * 2f * VirtualInput.GYRO_MOUSE_SCALE * 0.01f).toInt() to (0.5f * 2f * VirtualInput.GYRO_MOUSE_SCALE * 0.01f).toInt()), mOut.mice)
  val (motion, oOut) = input(Control.Gyro("g", 0.5f, 0.5f), gyro = GyroSetting(GyroMode.MOTION, holdControl = "g", active = Activation.HOLDING), kind = Kind.PS5)
  motion.motion(floatArrayOf(1f, 2f, 3f), floatArrayOf(0f, 9.8f, 0f), 7L); assertNull(oOut.pad?.gyro)
  motion.down(1, 400f, 180f); assertEquals(2f, oOut.pad!!.gyro!![1], e); assertEquals(7L, oOut.pad!!.motionTimestampNs)
  motion.up(1); assertNull(oOut.pad!!.gyro)
  val (off, fOut) = input(Control.Button("a", 0.5f, 0.5f, send = Send.SOUTH))
  off.down(1, 400f, 180f); off.motion(floatArrayOf(1f, 2f, 3f), floatArrayOf(0f, 9.8f, 0f), 7L)
  assertNull(fOut.pad!!.gyro); assertNull(fOut.pad!!.acceleration); assertTrue(fOut.mice.isEmpty())
 }

 @Test fun a_motion_only_controller_sends_motion() {
  val out = Out()
  val vi = VirtualInput(newController(Template.MOTION, "Motion", "m"), screen, out) { 7L }
  vi.motion(floatArrayOf(1f, 2f, 3f), floatArrayOf(0f, 9.8f, 0f), 7L)
  assertEquals(2f, out.pad!!.gyro!![1], e); assertEquals(9.8f, out.pad!!.acceleration!![1], e); assertEquals(7L, out.pad!!.motionTimestampNs)
  // A PS5 layout with a Gyro control sends motion while Gyro aim is Off too.
  val ps = Out()
  VirtualInput(VirtualController("p", "P", Kind.PS5, listOf(Control.Gyro("g", 0.5f, 0.5f)), GyroSetting()), screen, ps) { 7L }
   .motion(floatArrayOf(1f, 2f, 3f), floatArrayOf(0f, 9.8f, 0f), 7L)
  assertEquals(3f, ps.pad!!.gyro!![2], e)
 }

 @Test fun release_all_clears_everything() {
  val (vi, out) = input(Control.Button("a", 0.1f, 0.3f, send = Send.SOUTH), Control.Key("k", 0.5f, 0.3f, evdev = 57, label = "Space"),
   Control.Click("c", 0.9f, 0.3f, button = 1), Control.Stick("r", 0.75f, 0.7f, side = Side.RIGHT))
  vi.down(1, 80f, 108f); vi.down(2, 400f, 108f); vi.down(3, 720f, 108f); vi.down(4, 600f, 250f); vi.move(4, 630f, 250f)
  assertEquals(listOf(57 to true), out.keys); assertEquals(listOf(2), out.clicks)
  vi.releaseAll()
  assertEquals(listOf(57 to true, 57 to false), out.keys); assertEquals(listOf(2, 0), out.clicks)
  val p = out.pad!!; assertEquals(0, p.buttons); assertEquals(0f, p.rightStick[0], e)
  vi.move(4, 700f, 250f); assertEquals(0f, out.pad!!.rightStick[0], e)
 }

 @Test fun button_press_ticks_once() {
  val (vi, out) = input(Control.Button("a", 0.1f, 0.3f, send = Send.SOUTH), Control.Button("b", 0.5f, 0.3f, tick = false, send = Send.EAST))
  vi.down(1, 80f, 108f); vi.move(1, 82f, 110f); vi.move(1, 84f, 112f)
  assertEquals(1, out.ticks); assertEquals(1 shl PadBit.SOUTH, out.pad!!.buttons)
  vi.down(2, 400f, 108f); assertEquals(1, out.ticks)
  vi.up(1); vi.up(2); vi.down(1, 80f, 108f); assertEquals(2, out.ticks)
 }

 @Test fun scroll_and_dpad() {
  val (vi, out) = input(Control.Scroll("s", 0.1f, 0.3f), Control.DPad("d", 0.5f, 0.3f))
  vi.down(1, 80f, 108f); vi.move(1, 80f, 108f + VirtualInput.SCROLL_STEP_DP * 2.5f); assertEquals(listOf(0 to 2), out.scrolls)
  vi.down(2, 400f, 108f); vi.move(2, 430f, 80f); assertEquals(1, out.pad!!.dpad[0]); assertEquals(-1, out.pad!!.dpad[1])
 }

 @Test fun gyro_mouse_speed_does_not_depend_on_the_sample_rate() {
  fun total(samples: Int): Int {
   val (vi, out) = input(gyro = GyroSetting(GyroMode.MOUSE, 1f))
   for (i in 0..samples) vi.motion(floatArrayOf(0.3f, -1f, 0f), FloatArray(3), 1_000_000_000L + i * 40_000_000L / samples)
   return out.mice.sumOf { it.first }
  }
  assertEquals(40f, total(2).toFloat(), 1f); assertEquals(total(2).toFloat(), total(4).toFloat(), 1f)
 }

 @Test fun stale_gyro_is_not_applied() {
  var now = 1_000_000_000L
  val (vi, out) = input(gyro = GyroSetting(GyroMode.STICK, 0.5f), now = { now })
  vi.motion(floatArrayOf(0f, 1f, 0f), FloatArray(3), now); assertEquals(-0.5f, out.pad!!.rightStick[0], e)
  now += 150_000_000L; vi.down(1, 300f, 200f); assertEquals(0f, out.pad!!.rightStick[0], e)
 }

 @Test fun a_held_floating_stick_reports_where_the_thumb_landed() {
  val (vi, _) = input(Control.Stick("l", 0.2f, 0.7f, side = Side.LEFT))
  val at = FloatArray(2)
  assertFalse(vi.stickCentre(Side.LEFT, at))
  vi.down(1, 300f, 200f); vi.move(1, 320f, 210f)
  assertTrue(vi.stickCentre(Side.LEFT, at)); assertEquals(300f, at[0], e); assertEquals(200f, at[1], e)
  assertFalse(vi.stickCentre(Side.RIGHT, at))
  vi.up(1); assertFalse(vi.stickCentre(Side.LEFT, at))
 }

 @Test fun refresh_drops_a_stale_gyro_without_a_touch() {
  var now = 1_000_000_000L
  val (vi, out) = input(gyro = GyroSetting(GyroMode.STICK, 0.5f), now = { now })
  vi.motion(floatArrayOf(0f, 1f, 0f), FloatArray(3), now)
  vi.refresh(); assertEquals(-0.5f, out.pad!!.rightStick[0], e)
  now += 150_000_000L; vi.refresh(); assertEquals(0f, out.pad!!.rightStick[0], e)
 }

 @Test fun second_finger_on_a_held_stick_is_ignored() {
  val (vi, out) = input(Control.Stick("l", 0.2f, 0.7f, side = Side.LEFT))
  vi.down(1, 100f, 200f); vi.move(1, 118f, 200f)
  vi.down(2, 150f, 250f); vi.move(2, 300f, 250f)
  assertEquals(0.5f, out.pad!!.leftStick[0], e); assertEquals(0f, out.pad!!.leftStick[1], e)
  vi.up(2); assertEquals(0.5f, out.pad!!.leftStick[0], e)
 }

 @Test fun lifting_after_sliding_off_a_button_releases_it() {
  val (vi, out) = input(Control.Button("a", 0.1f, 0.3f, send = Send.SOUTH))
  vi.down(1, 80f, 108f); vi.move(1, 400f, 300f); assertEquals(1 shl PadBit.SOUTH, out.pad!!.buttons)
  vi.up(1); assertEquals(0, out.pad!!.buttons)
 }

 @Test fun release_all_lifts_held_stick_keys() {
  val (vi, out) = input(Control.StickKeys("wasd", 0.1f, 0.3f))
  vi.down(1, 80f, 108f); vi.move(1, 40f, 60f)
  assertEquals(setOf(17 to true, 30 to true), out.keys.toSet())
  vi.releaseAll(); assertEquals(setOf(17 to false, 30 to false), out.keys.drop(2).toSet())
 }

 @Test fun auto_fire_presses_and_releases_every_50_ms_while_held() {
  assertTrue(autoFirePressed(0)); assertTrue(autoFirePressed(49)); assertFalse(autoFirePressed(50)); assertFalse(autoFirePressed(99)); assertTrue(autoFirePressed(100))
  var now = 7_000_000_000L
  val (vi, out) = input(Control.Button("a", 0.1f, 0.3f, send = Send.SOUTH, autoFire = true), Control.Button("b", 0.5f, 0.3f, send = Send.EAST), now = { now })
  vi.down(1, 80f, 108f); vi.down(2, 400f, 108f)
  val both = (1 shl PadBit.SOUTH) or (1 shl PadBit.EAST)
  assertEquals(both, out.pad!!.buttons)
  now += 60_000_000L; vi.refresh(); assertEquals(1 shl PadBit.EAST, out.pad!!.buttons)
  now += 50_000_000L; vi.refresh(); assertEquals(both, out.pad!!.buttons)
  vi.up(1); now += 50_000_000L; vi.refresh(); assertEquals(1 shl PadBit.EAST, out.pad!!.buttons)
  // A new press starts pressed, whatever the clock's phase.
  now += 25_000_000L; vi.down(1, 80f, 108f); assertEquals(both, out.pad!!.buttons)
 }
}
