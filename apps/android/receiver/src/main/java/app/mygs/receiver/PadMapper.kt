package app.mygs.receiver

import android.hardware.Sensor
import android.os.Build
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import kotlin.math.hypot

/*
 * Per-controller mapping from Android key and axis events to the canonical MyGS pad state
 * (input/myinput ControllerState). Pure: plain numbers in, so it is tested on the JVM.
 *
 * Reference, for behaviour only: Moonlight Android keeps one context per InputDevice and
 * picks the stick, trigger and hat axes from what the device reports. Nothing is taken from
 * it. Scan codes are Linux input event codes; the Sony report order is the controller's own
 * input report, as input/myinput/src/kinds/dualsense.rs decodes it.
 */

private fun padSource(s:Int)=s and 0x401==0x401||s and 0x1000010==0x1000010
/**
 * A device's sources as far as they make it a controller: a joystick without stick axes is none
 * (the Xiaomi TV remote reports a joystick with one generic axis, and its arrows reached the game).
 */
fun controllerSources(sources:Int,sticks:Boolean)=if(sticks)sources else sources and 0x1000010.inv()
/** Joystick motion of a device that says it is a joystick and has no sticks (the remote). Not the virtual device: this TV delivers a controller's sticks from it. */
fun sticklessJoystick(sources:Int,sticks:Boolean)=sources and 0x1000010==0x1000010&&!sticks
/**
 * True when a key event belongs to a controller. A key named as a controller button always does:
 * this TV delivers some of them with a source or device that is not the controller's. Other keys
 * (d-pad, Back, Menu) need a controller source, and Android's fallback copies are never taken.
 */
fun isPadKey(keyCode:Int,fallback:Boolean,eventSource:Int,deviceSources:Int)=
 keyCode in KeyEvent.KEYCODE_BUTTON_A..KeyEvent.KEYCODE_BUTTON_MODE||keyCode in KeyEvent.KEYCODE_BUTTON_1..KeyEvent.KEYCODE_BUTTON_16||
 !fallback&&(padSource(eventSource)||padSource(deviceSources))

/** Canonical button bits. Bits 20 to 23 are the d-pad keys, kept here and never sent as buttons. */
object PadBit {
 const val SOUTH=0;const val EAST=1;const val WEST=2;const val NORTH=3;const val L1=4;const val R1=5
 const val SELECT=6;const val START=7;const val GUIDE=8;const val L3=9;const val R3=10;const val L2=11;const val R2=12
 const val TOUCHPAD=13;const val MISC=14
 const val UP=20;const val DOWN=21;const val LEFT=22;const val RIGHT=23
 const val WIRE_MASK=0xfffff
}

/**
 * The key code the launcher's screens should see for a controller key whose canonical bit is [bit]:
 * a Sony pad on the generic key layout names its buttons by report order (Cross arrives as BUTTON_B).
 * Only gamepad button codes are renamed; d-pad, Back and Menu keys and a key that is no button stay.
 */
fun menuKeyCode(bit:Int,keyCode:Int):Int {
 if(keyCode !in KeyEvent.KEYCODE_BUTTON_A..KeyEvent.KEYCODE_BUTTON_MODE||bit<0)return keyCode
 return when(bit){
  PadBit.SOUTH->KeyEvent.KEYCODE_BUTTON_A;PadBit.EAST->KeyEvent.KEYCODE_BUTTON_B;PadBit.WEST->KeyEvent.KEYCODE_BUTTON_X;PadBit.NORTH->KeyEvent.KEYCODE_BUTTON_Y
  PadBit.L1->KeyEvent.KEYCODE_BUTTON_L1;PadBit.R1->KeyEvent.KEYCODE_BUTTON_R1;PadBit.L2->KeyEvent.KEYCODE_BUTTON_L2;PadBit.R2->KeyEvent.KEYCODE_BUTTON_R2
  PadBit.SELECT->KeyEvent.KEYCODE_BUTTON_SELECT;PadBit.START->KeyEvent.KEYCODE_BUTTON_START;PadBit.GUIDE->KeyEvent.KEYCODE_BUTTON_MODE
  PadBit.L3->KeyEvent.KEYCODE_BUTTON_THUMBL;PadBit.R3->KeyEvent.KEYCODE_BUTTON_THUMBR
  // The touchpad click as the stock Sony layouts name it; the mute button means nothing to a screen.
  PadBit.TOUCHPAD->KeyEvent.KEYCODE_BUTTON_1
  else->KeyEvent.KEYCODE_UNKNOWN
 }
}

/** What Android says about one controller. [axes] holds each joystick axis with the lowest value it can take. */
data class PadDevice(val vendor:Int=0,val product:Int=0,val name:String="",val axes:Map<Int,Float> = UNKNOWN_AXES,
 /** The dead zone Android reports for the left stick (MotionRange.flat). */
 val flat:Float=0f,
 /** True when the device reports KEYCODE_BUTTON_C: its buttons arrive in report order through the generic key layout. */
 val hasButtonC:Boolean=false) {
 companion object {
  /** For an event with no device (Android 11 sends some pad events from device -1): the usual layout, every trigger name. */
  val UNKNOWN_AXES:Map<Int,Float> = mapOf(MotionEvent.AXIS_X to -1f,MotionEvent.AXIS_Y to -1f,MotionEvent.AXIS_Z to -1f,MotionEvent.AXIS_RZ to -1f,
   MotionEvent.AXIS_LTRIGGER to 0f,MotionEvent.AXIS_RTRIGGER to 0f,MotionEvent.AXIS_BRAKE to 0f,MotionEvent.AXIS_GAS to 0f,
   MotionEvent.AXIS_HAT_X to -1f,MotionEvent.AXIS_HAT_Y to -1f)
 }
}

enum class PadLayout {
 /** The key layout is right: Android key codes mean what they say. */
 STANDARD,
 /** A Sony pad on the kernel's Sony driver but the generic key layout: north and west arrive swapped. */
 SONY_DRIVER,
 /** A Sony pad with no kernel driver and the generic key layout: buttons arrive in the order of its input report. */
 SONY_REPORT,
}

/** Which axes and buttons mean what on one controller. Decided once, when the controller is first seen. */
class PadProfile(device:PadDevice) {
 /** A Sony pad: its touchpad reports as a second device. */
 val sony=device.vendor==0x054c
 val layout:PadLayout
 /** Has a left stick: a real controller, not a remote. */
 val stick=device.has(MotionEvent.AXIS_X)&&device.has(MotionEvent.AXIS_Y)
 val rightX:Int;val rightY:Int
 /** Every axis that can carry the left and the right trigger; the largest value wins. Empty: the triggers are buttons only. */
 val leftTriggers:List<Int>;val rightTriggers:List<Int>
 /** Trigger axes that rest at -1 (a centred axis used as a trigger). */
 val restsNegative:Set<Int>
 val hat=device.has(MotionEvent.AXIS_HAT_X)&&device.has(MotionEvent.AXIS_HAT_Y)
 val deadZone=device.flat.takeIf{it.isFinite()}?.coerceIn(0.05f,0.15f)?:0.05f
 init {
  fun has(vararg a:Int)=a.all(device::has)
  val named=has(MotionEvent.AXIS_LTRIGGER,MotionEvent.AXIS_RTRIGGER)||has(MotionEvent.AXIS_BRAKE,MotionEvent.AXIS_GAS)||has(MotionEvent.AXIS_BRAKE,MotionEvent.AXIS_THROTTLE)
  val spare=!named&&has(MotionEvent.AXIS_RX,MotionEvent.AXIS_RY)
  layout=when{sony&&spare&&device.hasButtonC->PadLayout.SONY_REPORT;sony&&spare->PadLayout.SONY_DRIVER;else->PadLayout.STANDARD}
  val zPair=if(has(MotionEvent.AXIS_Z,MotionEvent.AXIS_RZ))MotionEvent.AXIS_Z to MotionEvent.AXIS_RZ else null
  val rPair=if(has(MotionEvent.AXIS_RX,MotionEvent.AXIS_RY))MotionEvent.AXIS_RX to MotionEvent.AXIS_RY else null
  val right:Pair<Int,Int>?;val triggers:Pair<List<Int>,List<Int>>
  when {
   named->{
    right=zPair?:rPair
    // Throttle is the right trigger only beside a brake with no gas (some Xiaomi pads).
    val throttle=!device.has(MotionEvent.AXIS_GAS)&&!device.has(MotionEvent.AXIS_RTRIGGER)
    triggers=listOf(MotionEvent.AXIS_LTRIGGER,MotionEvent.AXIS_BRAKE).filter(device::has) to
     listOfNotNull(MotionEvent.AXIS_RTRIGGER,MotionEvent.AXIS_GAS,MotionEvent.AXIS_THROTTLE.takeIf{throttle}).filter(device::has)
   }
   // The Sony report: left stick, right stick on Z and RZ, then the triggers on RX and RY.
   layout==PadLayout.SONY_REPORT->{right=zPair;triggers=listOf(MotionEvent.AXIS_RX) to listOf(MotionEvent.AXIS_RY)}
   // The Linux gamepad order: right stick on RX and RY, triggers on Z and RZ.
   spare->{right=rPair;triggers=(zPair?.let{listOf(it.first) to listOf(it.second)})?:(emptyList<Int>() to emptyList())}
   else->{right=zPair;triggers=emptyList<Int>() to emptyList()}
  }
  rightX=right?.first?:-1;rightY=right?.second?:-1
  leftTriggers=triggers.first;rightTriggers=triggers.second
  restsNegative=(leftTriggers+rightTriggers).filter{(device.axes[it]?:0f)<0f}.toSet()
 }

 /** The canonical bit of a key, or -1 when it is not a controller button here. */
 fun bit(keyCode:Int,scanCode:Int):Int {
  when(layout){
   PadLayout.SONY_REPORT->if(scanCode in 304 until 304+SONY_REPORT_ORDER.size)return SONY_REPORT_ORDER[scanCode-304]
   // BTN_SOUTH, BTN_EAST, BTN_NORTH, BTN_WEST: the generic key layout names the last two the other way round.
   PadLayout.SONY_DRIVER->when(scanCode){304->return PadBit.SOUTH;305->return PadBit.EAST;307->return PadBit.NORTH;308->return PadBit.WEST}
   PadLayout.STANDARD->{}
  }
  // Keys the layout does not name: KEY_RECORD is the Xbox Share button, BTN_TRIGGER_HAPPY1 to 4 a d-pad sent as buttons.
  if(keyCode==KeyEvent.KEYCODE_UNKNOWN)when(scanCode){167->return PadBit.MISC;704->return PadBit.LEFT;705->return PadBit.RIGHT;706->return PadBit.UP;707->return PadBit.DOWN}
  return when(keyCode){
   KeyEvent.KEYCODE_BUTTON_A->PadBit.SOUTH;KeyEvent.KEYCODE_BUTTON_B->PadBit.EAST;KeyEvent.KEYCODE_BUTTON_X->PadBit.WEST;KeyEvent.KEYCODE_BUTTON_Y->PadBit.NORTH
   KeyEvent.KEYCODE_BUTTON_L1->PadBit.L1;KeyEvent.KEYCODE_BUTTON_R1->PadBit.R1;KeyEvent.KEYCODE_BUTTON_L2->PadBit.L2;KeyEvent.KEYCODE_BUTTON_R2->PadBit.R2
   KeyEvent.KEYCODE_BUTTON_SELECT->PadBit.SELECT;KeyEvent.KEYCODE_BUTTON_START->PadBit.START;KeyEvent.KEYCODE_BUTTON_MODE->PadBit.GUIDE
   KeyEvent.KEYCODE_BUTTON_THUMBL->PadBit.L3;KeyEvent.KEYCODE_BUTTON_THUMBR->PadBit.R3
   // The stock Sony layouts name the touchpad click BUTTON_1; Share on an Xbox pad is MEDIA_RECORD.
   KeyEvent.KEYCODE_BUTTON_1->PadBit.TOUCHPAD;KeyEvent.KEYCODE_MEDIA_RECORD->if(stick)PadBit.MISC else -1
   KeyEvent.KEYCODE_DPAD_UP->PadBit.UP;KeyEvent.KEYCODE_DPAD_DOWN->PadBit.DOWN;KeyEvent.KEYCODE_DPAD_LEFT->PadBit.LEFT;KeyEvent.KEYCODE_DPAD_RIGHT->PadBit.RIGHT
   // Some layouts name a controller's own View and Menu buttons BACK and MENU. A remote's stay with the app.
   KeyEvent.KEYCODE_BACK->if(stick)PadBit.SELECT else -1;KeyEvent.KEYCODE_MENU->if(stick)PadBit.START else -1
   else->-1
  }
 }
 private companion object {
  /** Scan codes 304 to 318 on a Sony pad with no kernel driver: its report's button order. */
  val SONY_REPORT_ORDER=intArrayOf(PadBit.WEST,PadBit.SOUTH,PadBit.EAST,PadBit.NORTH,PadBit.L1,PadBit.R1,PadBit.L2,PadBit.R2,
   PadBit.SELECT,PadBit.START,PadBit.L3,PadBit.R3,PadBit.GUIDE,PadBit.TOUCHPAD,PadBit.MISC)
 }
}
private fun PadDevice.has(axis:Int)=axes.containsKey(axis)

/** The live state of one controller. [zone]: a stick dead zone (0..1) in place of the profile's; null keeps the profile's. */
class PadState(val profile:PadProfile,private val zone:()->Float?={null}) {
 private var keys=0
 val left=FloatArray(2);val right=FloatArray(2)
 private val analog=FloatArray(2);private val hat=IntArray(2)
 // Android reports 0 for an axis until it first moves, which on a trigger resting at -1 would read as half pressed.
 private val moved=mutableSetOf<Int>()
 /** The pad's own latest motion ([PadSensors]), or null when it sends none. */
 var motion:MotionSample?=null

 /** True when the key is a button of this controller. */
 fun key(keyCode:Int,scanCode:Int,down:Boolean):Boolean {
  val bit=profile.bit(keyCode,scanCode);if(bit<0)return false
  keys=if(down)keys or (1 shl bit) else keys and (1 shl bit).inv();return true
 }
 fun axes(read:(Int)->Float){
  stick(left,read(MotionEvent.AXIS_X),read(MotionEvent.AXIS_Y))
  if(profile.rightX>=0)stick(right,read(profile.rightX),read(profile.rightY))
  analog[0]=trigger(profile.leftTriggers,read);analog[1]=trigger(profile.rightTriggers,read)
  if(profile.hat){hat[0]=step(read(MotionEvent.AXIS_HAT_X));hat[1]=step(read(MotionEvent.AXIS_HAT_Y))}
 }
 /** A round dead zone: a stick pushed along one axis keeps its small drift on the other. */
 private fun stick(out:FloatArray,x:Float,y:Float){
  val live=x.isFinite()&&y.isFinite()&&hypot(x,y)>(zone()?:profile.deadZone)
  out[0]=if(live)x.coerceIn(-1f,1f) else 0f;out[1]=if(live)y.coerceIn(-1f,1f) else 0f
 }
 private fun trigger(axes:List<Int>,read:(Int)->Float):Float=axes.maxOfOrNull{axis->
  val raw=read(axis).takeIf{it.isFinite()}?:0f
  if(axis !in profile.restsNegative)raw else {if(raw!=0f)moved.add(axis);if(axis in moved)(raw+1f)/2f else 0f}
 }?.coerceIn(0f,1f)?:0f
 private fun step(v:Float)=if(v<-0.5f)-1 else if(v>0.5f)1 else 0
 private fun held(bit:Int)=keys shr bit and 1==1

 /** With trigger axes the value is the axis and the button follows it; without, a held trigger button is a full pull. */
 val triggers:FloatArray get()=FloatArray(2){i->if((if(i==0)profile.leftTriggers else profile.rightTriggers).isEmpty()&&held(PadBit.L2+i))1f else analog[i]}
 val buttons:Int get(){val t=triggers;return keys and PadBit.WIRE_MASK or (if(t[0]>TRIGGER_PRESSED)1 shl PadBit.L2 else 0) or (if(t[1]>TRIGGER_PRESSED)1 shl PadBit.R2 else 0)}
 /** The hat when it is pushed, else the d-pad keys: a controller may send either, or both. */
 val dpad:IntArray get()=intArrayOf(
  if(hat[0]!=0)hat[0] else (if(held(PadBit.RIGHT))1 else 0)-(if(held(PadBit.LEFT))1 else 0),
  if(hat[1]!=0)hat[1] else (if(held(PadBit.DOWN))1 else 0)-(if(held(PadBit.UP))1 else 0))
 companion object {
  /** As the desktop client does (host controller_relay/pads.rs). */
  const val TRIGGER_PRESSED=0.125f
 }
}

/** The kind the host is asked to emulate, from the controller's USB ids. */
fun controllerTypeOf(vendorId:Int,productId:Int):ControllerType=when(vendorId){
 0x054c->when(productId){0x0ce6->ControllerType.DUALSENSE;0x0df2->ControllerType.DUALSENSE_EDGE;else->ControllerType.DUALSHOCK4}
 0x045e->ControllerType.XBOX
 0x057e->if(productId==0x2009)ControllerType.SWITCH_PRO else ControllerType.GENERIC
 else->ControllerType.GENERIC
}
/** Xbox One and Series pads list four vibrators on Android 12 and later: two main motors, then the two impulse triggers. */
const val TRIGGER_VIBRATORS=4
/** Pure part of [capabilitiesOf], so fake devices test it: what Android 12 and later report for one pad. */
fun padFlags(sdk:Int,vibrators:Int,rgbLight:Boolean,playerLight:Boolean):Capabilities=
 Capabilities(motion=false,touchpad=false,rumble=vibrators>0,triggerRumble=sdk>=31&&vibrators>=TRIGGER_VIBRATORS,lights=sdk>=31&&(rgbLight||playerLight))
/** What one controller can do, as Android reports it: motion from its own sensors, rumble and lights from its own hardware. */
fun capabilitiesOf(device:InputDevice):Capabilities {
 val type=controllerTypeOf(device.vendorId,device.productId)
 // Only a family whose sensor axes are known ([padMotionAxes]) sends motion.
 val motion=Build.VERSION.SDK_INT>=31&&padMotionAxes(type,0f,0f,0f)!=null&&device.sensorManager.getDefaultSensor(Sensor.TYPE_GYROSCOPE)!=null
 val sdk=Build.VERSION.SDK_INT
 val vibrators=if(sdk>=31)device.vibratorManager.vibratorIds.size else if(device.vibrator.hasVibrator())1 else 0
 val lights=if(sdk>=31)runCatching{padLightsOf(device)}.getOrNull() else null
 val flags=padFlags(sdk,vibrators,lights?.rgb!=null,lights?.player!=null)
 return flags.copy(motion=motion,battery=sdk>=31&&device.batteryState.isPresent,touchpad=type==ControllerType.DUALSENSE||type==ControllerType.DUALSENSE_EDGE||type==ControllerType.DUALSHOCK4)
}
