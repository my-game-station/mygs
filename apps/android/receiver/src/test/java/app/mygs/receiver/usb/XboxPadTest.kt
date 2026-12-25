package app.mygs.receiver.usb

import app.mygs.receiver.PadBit
import app.mygs.receiver.PadProfile
import app.mygs.receiver.PadState
import org.junit.Assert.*
import org.junit.Test

class XboxPadTest {
 private fun packet(vararg v:Int)=ByteArray(v.size){v[it].toByte()}
 private fun bits(vararg b:Int)=b.fold(0){acc,x->acc or (1 shl x)}
 /** A report through the same mapper a pad Android knows goes through: keys by [XBOX_KEYS], axes by [XBOX_AXES]. */
 private fun mapped(r:XboxReport):PadState {
  val pad=PadState(PadProfile(xboxPadDevice(0x045e,0x028e,"pad")))
  for((bit,key) in XBOX_KEYS)pad.key(key,0,r.buttons shr bit and 1==1)
  pad.axes{axis->r.axes[XBOX_AXES.indexOf(axis)]}
  return pad
 }

 @Test fun interfaces_name_the_family(){
  assertEquals(XboxFamily.X360,xboxFamily(0xff,0x5d,0x01))
  assertEquals(XboxFamily.ONE,xboxFamily(0xff,0x47,0xd0))
  // The 360 pad's headset interface, a HID pad and a hub are not pads for this driver.
  assertNull(xboxFamily(0xff,0x5d,0x03));assertNull(xboxFamily(0x03,0x00,0x00));assertNull(xboxFamily(0x09,0x00,0x00))
 }

 @Test fun an_xbox_360_report_becomes_buttons_sticks_and_triggers(){
  val p=XboxPadProtocol(XboxFamily.X360)
  // Up, Start and L3; LB, Guide, A and Y; left trigger full, right half; left stick full left and up, right stick right and down.
  val r=p.read(packet(0x00,0x14,0x51,0x95,0xff,0x80,0x00,0x80,0xff,0x7f,0xff,0x7f,0x00,0x80,0,0,0,0,0,0),20)
  assertNull(r.reply)
  val s=r.report!!
  assertEquals(bits(PadBit.UP,PadBit.START,PadBit.L3,PadBit.L1,PadBit.GUIDE,PadBit.SOUTH,PadBit.NORTH),s.buttons)
  assertArrayEquals(floatArrayOf(-1f,-1f,1f,1f,1f,128/255f),s.axes,0.001f)
  val pad=mapped(s)
  assertEquals(bits(PadBit.START,PadBit.L3,PadBit.L1,PadBit.GUIDE,PadBit.SOUTH,PadBit.NORTH,PadBit.L2,PadBit.R2),pad.buttons)
  assertArrayEquals(intArrayOf(0,-1),pad.dpad)
  assertArrayEquals(floatArrayOf(-1f,-1f),pad.left,0.001f);assertArrayEquals(floatArrayOf(1f,1f),pad.right,0.001f)
  assertArrayEquals(floatArrayOf(1f,128/255f),pad.triggers,0.001f)
 }

 @Test fun other_xbox_360_messages_and_short_reads_change_nothing(){
  val p=XboxPadProtocol(XboxFamily.X360)
  assertNull(p.read(packet(0x01,0x03,0x06),3).report)
  assertNull(p.read(packet(0x08,0x03,0x00),3).report)
  assertNull(p.read(packet(0x00,0x14,0xff,0xff,0,0,0,0),8).report)
 }

 @Test fun an_xbox_one_report_becomes_buttons_sticks_and_triggers(){
  val p=XboxPadProtocol(XboxFamily.ONE)
  // Menu, B and X; Down, Right, RB and R3; left trigger full (1023), right 0; left stick right and down, right stick centred.
  val r=p.read(packet(0x20,0x00,0x07,0x0e,0x64,0xaa,0xff,0x03,0x00,0x00,0xff,0x7f,0x00,0x80,0x00,0x00,0x00,0x00),18)
  assertNull(r.reply)
  val s=r.report!!
  assertEquals(bits(PadBit.START,PadBit.EAST,PadBit.WEST,PadBit.DOWN,PadBit.RIGHT,PadBit.R1,PadBit.R3),s.buttons)
  assertArrayEquals(floatArrayOf(1f,1f,0f,0f,1f,0f),s.axes,0.001f)
  val pad=mapped(s)
  assertEquals(bits(PadBit.START,PadBit.EAST,PadBit.WEST,PadBit.R1,PadBit.R3,PadBit.L2),pad.buttons)
  assertArrayEquals(intArrayOf(1,1),pad.dpad)
  assertArrayEquals(floatArrayOf(1f,1f),pad.left,0.001f);assertArrayEquals(floatArrayOf(0f,0f),pad.right,0.001f)
 }

 @Test fun xbox_one_guide_arrives_alone_is_answered_and_stays_across_reports(){
  val p=XboxPadProtocol(XboxFamily.ONE)
  val held=p.read(packet(0x07,0x30,0x09,0x02,0x01,0x5b),6)
  assertEquals(bits(PadBit.GUIDE),held.report!!.buttons)
  assertArrayEquals(packet(0x01,0x20,0x09,0x09,0x00,0x07,0x20,0x02,0x00,0x00,0x00,0x00,0x00),held.reply)
  val a=p.read(packet(0x20,0x00,0x08,0x0e,0x10,0x00,0,0,0,0,0,0,0,0,0,0,0,0),18).report!!
  assertEquals(bits(PadBit.GUIDE,PadBit.SOUTH),a.buttons)
  // Without the acknowledge flag nothing is sent back; the buttons of the last report stay.
  val up=p.read(packet(0x07,0x20,0x0a,0x02,0x00,0x5b),6)
  assertNull(up.reply);assertEquals(bits(PadBit.SOUTH),up.report!!.buttons)
  assertNull(p.read(packet(0x03,0x20,0x01,0x04,0x80,0,0,0),8).report)
 }

 @Test fun init_sequence_per_family(){
  assertEquals(listOf(listOf<Byte>(0x01,0x03,0x06)),XboxPadProtocol(XboxFamily.X360).init().map{it.toList()})
  val one=XboxPadProtocol(XboxFamily.ONE)
  assertEquals(listOf(listOf<Byte>(0x05,0x20,0x00,0x01,0x00)),one.init().map{it.toList()})
  // What follows the power-on message carries the next sequence number.
  assertEquals(1,one.rumble(0,0)[2].toInt())
 }

 @Test fun rumble_messages_per_family(){
  assertArrayEquals(packet(0x00,0x08,0x00,0xff,0x40,0x00,0x00,0x00),XboxPadProtocol(XboxFamily.X360).rumble(255,64))
  assertArrayEquals(packet(0x09,0x00,0x00,0x09,0x00,0x0f,0x00,0x00,100,25,0xff,0x00,0xff),XboxPadProtocol(XboxFamily.ONE).rumble(255,64))
  assertArrayEquals(packet(0x09,0x00,0x00,0x09,0x00,0x0f,0x00,0x00,0,0,0xff,0x00,0xff),XboxPadProtocol(XboxFamily.ONE).rumble(0,0))
 }
}
