package app.mygs.receiver.usb

import android.view.KeyEvent
import android.view.MotionEvent
import app.mygs.receiver.PadBit
import app.mygs.receiver.PadDevice

/*
 * The USB formats of wired Xbox 360 and Xbox One pads, for the built-in driver ([XboxUsbDriver]).
 * Pure: bytes in, bytes out, so fixture packets test it on the JVM.
 *
 * References, for the formats only: Microsoft's published Gaming Input Protocol documents
 * (MS-GIPUSB) for the Xbox One and Series family, and the public descriptions of the Xbox 360
 * wired controller's 20-byte report and its rumble and light messages. No driver code was
 * read for this, copied or translated. Not tested on hardware.
 */

enum class XboxFamily { X360, ONE }

/** The family of a USB interface by its vendor-specific class triple, or null when it is not such a pad. */
fun xboxFamily(interfaceClass:Int,subclass:Int,protocol:Int):XboxFamily? = when {
 interfaceClass!=0xff->null
 subclass==0x5d&&protocol==0x01->XboxFamily.X360
 subclass==0x47&&protocol==0xd0->XboxFamily.ONE
 else->null
}

/** [XboxReport.axes] in order, as the Android joystick axes the pad's events carry. */
val XBOX_AXES=intArrayOf(MotionEvent.AXIS_X,MotionEvent.AXIS_Y,MotionEvent.AXIS_Z,MotionEvent.AXIS_RZ,MotionEvent.AXIS_LTRIGGER,MotionEvent.AXIS_RTRIGGER)
/** The Android key each [PadBit] of a report is sent as: the standard layout, the d-pad as keys. */
val XBOX_KEYS=mapOf(PadBit.SOUTH to KeyEvent.KEYCODE_BUTTON_A,PadBit.EAST to KeyEvent.KEYCODE_BUTTON_B,PadBit.WEST to KeyEvent.KEYCODE_BUTTON_X,PadBit.NORTH to KeyEvent.KEYCODE_BUTTON_Y,
 PadBit.L1 to KeyEvent.KEYCODE_BUTTON_L1,PadBit.R1 to KeyEvent.KEYCODE_BUTTON_R1,PadBit.SELECT to KeyEvent.KEYCODE_BUTTON_SELECT,PadBit.START to KeyEvent.KEYCODE_BUTTON_START,
 PadBit.GUIDE to KeyEvent.KEYCODE_BUTTON_MODE,PadBit.L3 to KeyEvent.KEYCODE_BUTTON_THUMBL,PadBit.R3 to KeyEvent.KEYCODE_BUTTON_THUMBR,
 PadBit.UP to KeyEvent.KEYCODE_DPAD_UP,PadBit.DOWN to KeyEvent.KEYCODE_DPAD_DOWN,PadBit.LEFT to KeyEvent.KEYCODE_DPAD_LEFT,PadBit.RIGHT to KeyEvent.KEYCODE_DPAD_RIGHT)
/** What Android would say about the pad, for [app.mygs.receiver.PadProfile]: sticks resting at the centre, triggers at 0, no hat. */
fun xboxPadDevice(vendor:Int,product:Int,name:String)=PadDevice(vendor,product,name,XBOX_AXES.associateWith{if(it==MotionEvent.AXIS_LTRIGGER||it==MotionEvent.AXIS_RTRIGGER)0f else -1f})

/**
 * One input report. [buttons] are [PadBit] bits, the d-pad included and the triggers not.
 * [axes] follow [XBOX_AXES]: sticks -1..1 with down positive, as Android reports them; triggers 0..1.
 */
class XboxReport(val buttons:Int,val axes:FloatArray)

/** One pad's protocol state: Xbox One pads send Guide in its own message and number what they are sent. */
class XboxPadProtocol(val family:XboxFamily) {
 /** What [read] made of a packet: a new state, and a message the pad must be sent back, either may be null. */
 class Reading(val report:XboxReport?,val reply:ByteArray?)
 private var buttons=0;private var axes=FloatArray(6);private var sequence=0

 /** Sent once after the interface is claimed. Xbox 360: light the first player's quadrant. Xbox One: power on, or it stays silent. */
 fun init():List<ByteArray> = when(family){
  XboxFamily.X360->listOf(bytes(0x01,0x03,0x06))
  XboxFamily.ONE->listOf(bytes(0x05,0x20,next(),0x01,0x00))
 }
 /** Both motors, levels 0 to 255; 0 and 0 stops them. The pad holds a level until the next message. */
 fun rumble(strong:Int,weak:Int):ByteArray = when(family){
  XboxFamily.X360->bytes(0x00,0x08,0x00,strong.coerceIn(0,255),weak.coerceIn(0,255),0x00,0x00,0x00)
  // Motors only (mask 0x0f with the trigger levels at 0), levels 0 to 100, held as long as the pad allows.
  XboxFamily.ONE->bytes(0x09,0x00,next(),0x09,0x00,0x0f,0x00,0x00,strong.coerceIn(0,255)*100/255,weak.coerceIn(0,255)*100/255,0xff,0x00,0xff)
 }
 /** The first [n] bytes of [p], as read from the pad's interrupt endpoint. Messages that are not input change nothing. */
 fun read(p:ByteArray,n:Int):Reading = when(family){
  XboxFamily.X360->Reading(if(n>=14&&p[0].toInt()==0x00&&u(p,1)==0x14)x360(p) else null,null)
  XboxFamily.ONE->when {
   n>=18&&u(p,0)==0x20->Reading(one(p),null)
   // Guide, in its own message; with the acknowledge flag set the pad repeats it until it is answered.
   n>=5&&u(p,0)==0x07->{
    buttons=buttons and (1 shl PadBit.GUIDE).inv() or (if(u(p,4) and 1!=0)1 shl PadBit.GUIDE else 0)
    Reading(XboxReport(buttons,axes),if(u(p,1) and 0x10!=0)bytes(0x01,0x20,u(p,2),0x09,0x00,0x07,0x20,0x02,0x00,0x00,0x00,0x00,0x00) else null)
   }
   else->Reading(null,null)
  }
 }
 private fun x360(p:ByteArray):XboxReport {
  val a=u(p,2);val b=u(p,3)
  buttons=bit(a,0x01,PadBit.UP) or bit(a,0x02,PadBit.DOWN) or bit(a,0x04,PadBit.LEFT) or bit(a,0x08,PadBit.RIGHT) or
   bit(a,0x10,PadBit.START) or bit(a,0x20,PadBit.SELECT) or bit(a,0x40,PadBit.L3) or bit(a,0x80,PadBit.R3) or
   bit(b,0x01,PadBit.L1) or bit(b,0x02,PadBit.R1) or bit(b,0x04,PadBit.GUIDE) or
   bit(b,0x10,PadBit.SOUTH) or bit(b,0x20,PadBit.EAST) or bit(b,0x40,PadBit.WEST) or bit(b,0x80,PadBit.NORTH)
  axes=floatArrayOf(stick(p,6),-stick(p,8),stick(p,10),-stick(p,12),u(p,4)/255f,u(p,5)/255f)
  return XboxReport(buttons,axes)
 }
 private fun one(p:ByteArray):XboxReport {
  val a=u(p,4);val b=u(p,5)
  buttons=buttons and (1 shl PadBit.GUIDE) or
   bit(a,0x04,PadBit.START) or bit(a,0x08,PadBit.SELECT) or bit(a,0x10,PadBit.SOUTH) or bit(a,0x20,PadBit.EAST) or bit(a,0x40,PadBit.WEST) or bit(a,0x80,PadBit.NORTH) or
   bit(b,0x01,PadBit.UP) or bit(b,0x02,PadBit.DOWN) or bit(b,0x04,PadBit.LEFT) or bit(b,0x08,PadBit.RIGHT) or
   bit(b,0x10,PadBit.L1) or bit(b,0x20,PadBit.R1) or bit(b,0x40,PadBit.L3) or bit(b,0x80,PadBit.R3)
  axes=floatArrayOf(stick(p,10),-stick(p,12),stick(p,14),-stick(p,16),trigger(p,6),trigger(p,8))
  return XboxReport(buttons,axes)
 }
 private fun next()=sequence.also{sequence=(sequence+1) and 0xff}
 private companion object {
  fun bytes(vararg v:Int)=ByteArray(v.size){v[it].toByte()}
  fun u(p:ByteArray,i:Int)=p[i].toInt() and 0xff
  fun bit(byte:Int,mask:Int,pad:Int)=if(byte and mask!=0)1 shl pad else 0
  /** Signed 16 bits, little endian, up and right positive on the wire. */
  fun stick(p:ByteArray,i:Int)=((u(p,i) or (u(p,i+1) shl 8)).toShort()/32768f).coerceIn(-1f,1f)
  /** Ten bits, little endian. */
  fun trigger(p:ByteArray,i:Int)=((u(p,i) or (u(p,i+1) shl 8))/1023f).coerceIn(0f,1f)
 }
}
