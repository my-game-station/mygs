package app.mygs.core.virtual

import app.mygs.receiver.Capabilities
import app.mygs.receiver.ControllerType
import org.junit.Assert.*
import org.junit.Test

class ControllerChoiceTest {
 private fun vc(kind: Kind = Kind.XBOX, controls: List<Control> = emptyList(), gyro: GyroSetting = GyroSetting()) = VirtualController("id-$kind", "n", kind, controls, gyro)
 private val pad = Capabilities(motion = true, touchpad = true, rumble = true)

 @Test fun auto_hides_when_a_pad_connects() {
  val c = ControllerChoice(OnScreen.AUTO, vc())
  assertTrue(c.showing)
  c.physicalConnected(4, ControllerType.DUALSENSE, pad)
  assertFalse(c.showing); assertEquals(ControllerChoice.Active.Physical(4, ControllerType.DUALSENSE), c.active)
 }
 @Test fun auto_returns_when_it_disconnects() {
  val c = ControllerChoice(OnScreen.AUTO, vc())
  c.physicalConnected(4, ControllerType.DUALSENSE, pad); c.physicalGone(4)
  assertTrue(c.showing); assertTrue(c.active is ControllerChoice.Active.Virtual)
 }
 @Test fun on_keeps_virtual_with_a_pad() {
  val c = ControllerChoice(OnScreen.ON, vc())
  c.physicalConnected(4, ControllerType.DUALSENSE, pad)
  assertTrue(c.showing); assertTrue(c.drain().isEmpty())
 }
 @Test fun off_with_no_pad_has_no_controller() {
  val c = ControllerChoice(OnScreen.OFF, vc())
  assertFalse(c.showing); assertEquals(ControllerChoice.Active.None, c.active)
  c.physicalConnected(4, ControllerType.XBOX, pad)
  assertEquals(ControllerChoice.Active.Physical(4, ControllerType.XBOX), c.active)
 }
 @Test fun swap_releases_before_the_new_one() {
  val c = ControllerChoice(OnScreen.AUTO, vc())
  c.physicalConnected(4, ControllerType.XBOX, pad)
  val e = c.drain()
  assertEquals(1, e.size); assertTrue(e[0].releaseFirst); assertEquals(ControllerType.XBOX, e[0].type)
  assertTrue(c.drain().isEmpty())
 }
 @Test fun kind_change_reconnects() {
  val c = ControllerChoice(OnScreen.AUTO, vc(Kind.XBOX))
  c.physicalConnected(4, ControllerType.DUALSENSE, pad)
  assertTrue(c.drain().single().reconnects)
  c.pick(vc(Kind.KEYBOARD_MOUSE)); c.setOnScreen(OnScreen.ON)
  val e = c.drain().single(); assertTrue(e.reconnects); assertNull(e.type); assertNull(e.caps)
 }
 @Test fun same_kind_does_not() {
  val c = ControllerChoice(OnScreen.AUTO, vc(Kind.XBOX))
  c.physicalConnected(4, ControllerType.XBOX, pad)
  assertFalse(c.drain().single().reconnects)
 }
 @Test fun first_pad_plays_then_next_takes_over() {
  val c = ControllerChoice(OnScreen.AUTO, vc())
  c.physicalConnected(1, ControllerType.XBOX, pad); c.physicalConnected(2, ControllerType.DUALSENSE, pad)
  assertEquals(1, (c.active as ControllerChoice.Active.Physical).deviceId)
  c.drain(); c.physicalGone(1)
  assertEquals(2, (c.active as ControllerChoice.Active.Physical).deviceId); assertTrue(c.drain().single().releaseFirst)
 }
 @Test fun virtual_capabilities() {
  assertEquals(Capabilities(false, false, true), ControllerChoice.capabilities(vc(Kind.XBOX)))
  assertEquals(Capabilities(false, false, true), ControllerChoice.capabilities(vc(Kind.PS5)))
  assertEquals(Capabilities(true, true, true), ControllerChoice.capabilities(vc(Kind.PS5, listOf(Control.Gyro("g", 0f, 0f), Control.Touchpad("t", 0f, 0f)))))
  assertTrue(ControllerChoice.capabilities(vc(Kind.PS5, gyro = GyroSetting(GyroMode.MOTION)))!!.motion)
  assertNull(ControllerChoice.capabilities(vc(Kind.KEYBOARD_MOUSE)))
 }
 @Test fun another_layout_of_the_same_controller_swaps_nothing() {
  val c = ControllerChoice(OnScreen.ON, vc())
  val tuned = vc().copy(gyro = GyroSetting(GyroMode.STICK, 2f))
  c.pick(tuned)
  assertEquals(ControllerChoice.Active.Virtual(tuned), c.active); assertTrue(c.drain().isEmpty())
  // Motion on a DualSense layout changes what it can do: it arrives again.
  val ps5 = vc(Kind.PS5); c.pick(ps5); c.drain()
  c.pick(ps5.copy(gyro = GyroSetting(GyroMode.MOTION)))
  assertEquals(1, c.drain().size)
 }

 @Test fun with_controller_lays_the_layout_over_a_connected_pad() {
  val c = ControllerChoice(OnScreen.BOTH, vc())
  // No pad: as Auto, the on-screen controller plays alone.
  assertTrue(c.active is ControllerChoice.Active.Virtual); assertTrue(c.showing); assertFalse(c.combined)
  c.drain()
  c.physicalConnected(4, ControllerType.DUALSENSE, pad)
  assertEquals(ControllerChoice.Active.Physical(4, ControllerType.DUALSENSE), c.active)
  assertTrue(c.showing); assertTrue(c.combined)
  // The host sees the pad: its type and capabilities.
  assertEquals(ControllerType.DUALSENSE, c.drain().single().type); assertEquals(pad, c.capsOf(c.active))
  c.setOnScreen(OnScreen.AUTO); assertFalse(c.showing); assertFalse(c.combined); assertTrue(c.drain().isEmpty())
 }
}
