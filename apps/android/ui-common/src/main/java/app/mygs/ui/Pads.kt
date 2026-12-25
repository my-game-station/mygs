package app.mygs.ui

import android.os.Build
import android.os.SystemClock
import android.os.VibrationEffect
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.Window
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.window.DialogWindowProvider
import app.mygs.receiver.PadDevice
import app.mygs.receiver.PadProfile
import app.mygs.receiver.PadState
import app.mygs.receiver.padDevice
import app.mygs.receiver.menuKeyCode
import app.mygs.core.pads.*

// Controllers attached to this device: which are pads, their live input, rumble and lights,
// and the triggers read as keys. Shared by the TV and phone apps.

/** A real controller has gamepad buttons and sticks; TV remotes report only one of them. */
fun isPad(sources:Int)=sources and InputDevice.SOURCE_GAMEPAD==InputDevice.SOURCE_GAMEPAD&&sources and InputDevice.SOURCE_JOYSTICK==InputDevice.SOURCE_JOYSTICK

/** A gamepad attached to this device, by its input device id. */
data class LocalPad(val deviceId:Int,val name:String)

/** Gamepads attached to this device. */
fun localPads():List<LocalPad> = InputDevice.getDeviceIds().toList().mapNotNull{InputDevice.getDevice(it)}
 .filter{!it.isVirtual&&isPad(it.sources)}
 .map{LocalPad(it.id,it.name)}

/** The drawing family of a controller attached to this device, from its USB ids and name. */
fun localPadFamily(deviceId:Int):String=InputDevice.getDevice(deviceId)?.let{padFamily(it.vendorId,it.productId,it.name)}?:"generic"

/** True when an event from device [id] belongs to the controller [underTest]: its own id, or the virtual device (-1) when it is the only pad, as InputCapture reads it. */
internal fun padOwns(underTest:Int,id:Int,onlyPad:()->Int?)=underTest>=0&&(id==underTest||id<0&&onlyPad()==underTest)

/** Live input of a controller attached to this device, fed by the activity while its test is open. */
class LocalPadMonitor {
 var deviceId=-1;set(value){field=value;pad=null}
 var reading by mutableStateOf(PadReading());private set
 /** The open test page's findings: every reading is folded in, not only the drawn ones. */
 var test:PadTest?=null
 // The same per-controller mapping the stream uses, so the page shows what a game would get.
 private var pad:PadState?=null
 // Described by the controller under test, not the event's device: some TVs send its events from the virtual keyboard (-1).
 private fun pad()=pad?:PadState(PadProfile(InputDevice.getDevice(deviceId)?.let(::padDevice)?:PadDevice())).also{pad=it}
 /** True when an event from device [id] is the controller under test's. */
 fun owns(id:Int)=capturing&&padOwns(deviceId,id){localPads().singleOrNull()?.deviceId}
 /** True while a test runs: the controller under test only lights the page. Before it, and after its East button is held, it navigates like any other. */
 var capturing by mutableStateOf(false)
 /** Held for one second, by page button index: East (Circle or B) finishes the test. */
 var onHold:((Int)->Unit)?=null
 private val downAt=LongArray(PadButton.MUTE+1)
 private var sticks=FloatArray(4)
 // The key whose hold fired, until its release: after Hold B leaves the page, its repeats and release must not reach the screens as a second Back.
 private var heldDevice=-1;private var heldKey=-1
 private fun publish(p:PadState){
  reading=padReadingOf(p.buttons,p.triggers,p.dpad,sticks);test?.record(reading)
 }
 fun key(e:KeyEvent):Boolean {
  if(!owns(e.deviceId)||e.flags and KeyEvent.FLAG_FALLBACK!=0)return false
  val p=pad();val i=PAD_PLACE[p.profile.bit(e.keyCode,e.scanCode)]?:return false
  val down=e.action==KeyEvent.ACTION_DOWN
  p.key(e.keyCode,e.scanCode,down)
  val now=SystemClock.uptimeMillis()
  if(down&&e.repeatCount==0)downAt[i]=now
  if(holdReached(down,e.repeatCount,downAt[i],now)){downAt[i]=0;heldDevice=e.deviceId;heldKey=e.keyCode;onHold?.invoke(i);if(!capturing)return true}
  if(!down){downAt[i]=0;swallow(e)}
  publish(p);return true
 }
 /** True for the rest of a held key whose hold fired (its repeats and release), wherever the app is now. */
 fun swallow(e:KeyEvent):Boolean {
  if(e.deviceId!=heldDevice||e.keyCode!=heldKey)return false
  if(e.action==KeyEvent.ACTION_UP){heldDevice=-1;heldKey=-1}
  return true
 }
 fun motion(e:MotionEvent):Boolean {
  if(!owns(e.deviceId)||!e.isFromSource(InputDevice.SOURCE_JOYSTICK))return false
  val p=pad();p.axes(e::getAxisValue)
  // The sticks raw, without the dead zone, so drift shows.
  val right=p.profile.rightX>=0
  sticks=floatArrayOf(e.getAxisValue(MotionEvent.AXIS_X),e.getAxisValue(MotionEvent.AXIS_Y),if(right)e.getAxisValue(p.profile.rightX) else 0f,if(right)e.getAxisValue(p.profile.rightY) else 0f)
  publish(p);return true
 }
 /** Starts a test with nothing held: input from before it is not carried in. */
 fun start(){clear();capturing=true}
 /** Ends the test. Its release is swallowed, never read, so what was held is forgotten here or the drawing would keep it lit and the next test would tick it. */
 fun finish(){capturing=false;clear()}
 private fun clear(){pad=null;reading=PadReading();sticks=FloatArray(4);downAt.fill(0)}
 fun reset(){deviceId=-1;finish();onHold=null;test=null}
}

/** Plays rumble steps on a controller attached to this device: the strong motor on the first vibrator, the light one on the second. */
fun rumbleLocal(deviceId:Int,steps:List<Triple<Float,Float,Int>>){
 val device=InputDevice.getDevice(deviceId)?:return
 val timings=longArrayOf(0)+steps.map{it.third.toLong()}
 fun wave(level:(Triple<Float,Float,Int>)->Float)=VibrationEffect.createWaveform(timings,intArrayOf(0)+steps.map{(level(it)*255).toInt()},-1)
 if(Build.VERSION.SDK_INT>=31){
  val ids=device.vibratorManager.vibratorIds
  if(ids.isEmpty())return
  val combined=android.os.CombinedVibration.startParallel()
  if(ids.size==1)combined.addVibrator(ids[0],wave{maxOf(it.first,it.second)})
  else{combined.addVibrator(ids[0],wave{it.first});combined.addVibrator(ids[1],wave{it.second})}
  device.vibratorManager.vibrate(combined.combine())
 }
 else @Suppress("DEPRECATION") device.vibrator.takeIf{it.hasVibrator()}?.vibrate(wave{maxOf(it.first,it.second)})
}

/** The colour light of a controller attached to this device (Android 12 and later), held while its test page is open. */
class LocalLights(private val session:android.hardware.lights.LightsManager.LightsSession,private val light:android.hardware.lights.Light){
 fun color(rgb:Int){
  val state=android.hardware.lights.LightState.Builder().setColor(if(rgb<0)0 else (0xFF000000.toInt() or rgb)).build()
  runCatching{session.requestLights(android.hardware.lights.LightsRequest.Builder().addLight(light,state).build())}
 }
 fun close()=runCatching{session.close()}
 companion object {
  fun open(deviceId:Int):LocalLights?{
   if(Build.VERSION.SDK_INT<31)return null
   val manager=InputDevice.getDevice(deviceId)?.lightsManager?:return null
   val light=manager.lights.firstOrNull{it.hasRgbControl()}?:return null
   return runCatching{LocalLights(manager.openSession(),light)}.getOrNull()
  }
 }
}

/** A trigger read as a button, with room between press and release so a resting finger does not chatter: pressed above 0.6, released below 0.3. */
fun triggerHeld(was:Boolean,value:Float)=if(was)value>=0.3f else value>0.6f

/**
 * LT and RT as KEYCODE_BUTTON_L2 and R2 for the launcher's screens: an Xbox pad over Bluetooth
 * sends its triggers only as axes. A device that sends real L2 and R2 keys is left to them.
 */
class TriggerKeys {
 private val held=mutableMapOf<Int,BooleanArray>()
 private val real=mutableSetOf<Int>()
 /** A real L2 or R2 from [device]: it is marked as sending its own keys. True drops the key, when a press read from its axis already stands for it,
  * or when [analog]: the pad's triggers are axes, read through [motion], and its key goes down at the lightest touch (a DualSense on the generic layout). */
 fun key(device:Int,code:Int,analog:()->Boolean={false}):Boolean {
  val side=CODES.indexOf(code);if(side<0)return false
  if(analog())return true
  real+=device
  return held[device]?.get(side)==true
 }
 /** The keys [device]'s trigger values make, as key code and down. A held press is still released once the device turned out to send its own keys. */
 fun motion(device:Int,left:Float,right:Float):List<Pair<Int,Boolean>> {
  val h=held.getOrPut(device){BooleanArray(2)}
  return listOf(left,right).mapIndexedNotNull{i,v->
   val next=triggerHeld(h[i],v)
   if(next==h[i]||next&&device in real)null else {h[i]=next;CODES[i] to next}
  }
 }
 private companion object { val CODES=listOf(KeyEvent.KEYCODE_BUTTON_L2,KeyEvent.KEYCODE_BUTTON_R2) }
}

/**
 * Controller keys as the launcher's screens read them: renamed by the controller's own layout
 * ([menuKeyCode]), so a DualSense on the generic key layout has Cross as A and L1 as L1. The stream
 * and the controller test read the raw event before this. [bit] is set by the activity to its
 * stream input's padBit, the same mapping a game gets.
 */
object MenuKeys {
 @Volatile var bit:(KeyEvent)->Int={-1}
 /** The four standard face buttons and the extra C and Z face buttons on generic layouts. */
 fun isFaceButton(code:Int)=code in KeyEvent.KEYCODE_BUTTON_A..KeyEvent.KEYCODE_BUTTON_Z
 /** [e] renamed, or null when its name is already right. */
 fun of(e:KeyEvent):KeyEvent?{
  val code=menuKeyCode(bit(e),e.keyCode);if(code==e.keyCode)return null
  return KeyEvent(e.downTime,e.eventTime,e.action,code,e.repeatCount,e.metaState,e.deviceId,e.scanCode,e.flags,e.source)
 }
 /** Android's fallback for a renamed key nothing took (A selects, B goes back), in place of the raw key's, which would be the wrong one (raw Cross is BUTTON_B, so Back). */
 private fun fallback(e:KeyEvent):KeyEvent?=when(e.keyCode){KeyEvent.KEYCODE_BUTTON_A->KeyEvent.KEYCODE_DPAD_CENTER;KeyEvent.KEYCODE_BUTTON_B->KeyEvent.KEYCODE_BACK;else->null}
  ?.let{KeyEvent(e.downTime,e.eventTime,e.action,it,e.repeatCount,e.metaState,e.deviceId,e.scanCode,e.flags or KeyEvent.FLAG_FALLBACK,e.source)}
 // Keys whose down went to their fallback, by device and code: the fallback then gets the rest of the press, as Android's own does.
 private val fellBack=HashSet<Long>()
 internal const val NO_FALLBACK=0;internal const val FALLBACK=1;internal const val FALLBACK_CANCELED=2
 /** Whether a renamed key's fallback is sent: only for a press whose first down nothing took, and then for all of it; a release something took cancels it. */
 internal fun fallbackStep(device:Int,code:Int,down:Boolean,repeat:Int,handled:Boolean):Int{
  val id=(device.toLong() shl 32) or (code.toLong() and 0xffffffffL)
  return when {
   down&&repeat==0->{fellBack.remove(id);if(handled)NO_FALLBACK else {fellBack+=id;FALLBACK}}
   down->if(id in fellBack)FALLBACK else NO_FALLBACK
   fellBack.remove(id)->if(handled)FALLBACK_CANCELED else FALLBACK
   else->NO_FALLBACK
  }
 }
 /** Sends a renamed key [t] through [send], and its fallback when nothing took the first down. Main thread only. */
 fun send(t:KeyEvent,send:(KeyEvent)->Boolean){
  val handled=send(t)
  val fb=fallback(t)?:return
  when(fallbackStep(t.deviceId,t.keyCode,t.action==KeyEvent.ACTION_DOWN,t.repeatCount,handled)){
   FALLBACK->send(fb)
   FALLBACK_CANCELED->send(KeyEvent.changeFlags(fb,fb.flags or KeyEvent.FLAG_CANCELED))
  }
 }
 /** Sends [e] renamed through [send], with its fallback when nothing took it. False when [e] needs no renaming and was not sent. */
 fun dispatch(e:KeyEvent,send:(KeyEvent)->Boolean):Boolean{
  send(of(e)?:return false,send)
  return true
 }
}

/** Gives a dialog the renamed controller keys ([MenuKeys]): a dialog's window never passes its keys through the activity. Call first in the dialog's content. */
@Composable
fun PadKeysInDialog(){
 val view=LocalView.current
 DisposableEffect(view){
  val w=(view.parent as? DialogWindowProvider)?.window;val cb=w?.callback
  if(w!=null&&cb!=null)w.callback=object:Window.Callback by cb{override fun dispatchKeyEvent(e:KeyEvent)=MenuKeys.dispatch(e,cb::dispatchKeyEvent)||cb.dispatchKeyEvent(e)}
  onDispose{if(w!=null&&cb!=null)w.callback=cb}
 }
}
