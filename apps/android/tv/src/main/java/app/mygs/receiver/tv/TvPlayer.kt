package app.mygs.receiver.tv

import android.os.SystemClock
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import app.mygs.core.stream.Phase
import app.mygs.core.stream.StreamPlayer
import app.mygs.receiver.HapticRouter
import app.mygs.receiver.InputCapture
import app.mygs.receiver.OverlayStickGuard
import app.mygs.receiver.PadBit
import org.json.JSONObject
import app.mygs.core.settings.ClientSettings
import app.mygs.receiver.isStreamPad

/**
 * The TV's key rules over a [StreamPlayer]: input comes from the activity's key and motion
 * events; the in-game overlay opens with a short press of the controller's Guide button, remote
 * Back, or Select + Start held for one second. Guide held goes to the game ([GuideHold]). Select + Y
 * held for one second opens the soft keyboard; while it shows the controller drives it ([TypingKeys]).
 */
class TvPlayer(
 haptics:HapticRouter,
 /** What Settings asks of each attach now ([app.mygs.core.stream.StreamSetup.attach]): bitrate, audio codec, error correction. */
 wanted:()->JSONObject={JSONObject()},
 /** Settings as saved now ([StreamPlayer]'s `saved`); null during a stream matrix run, which sets its own. */
 saved:()->ClientSettings?={null},
):StreamPlayer(haptics,wanted,saved) {

 fun deviceAdded(id:Int){seat(InputDevice.getDevice(id))}

 private val overlayStick=OverlayStickGuard()
 override fun inputReset(){keysReset();back.reset()}
 private fun keysReset(){overlayStick.reset();combo.reset();keysCombo.reset();ui.removeCallbacks(comboMenu);ui.removeCallbacks(comboKeyboard);ui.removeCallbacks(guideDue);guide.reset()}
 private val promptKeys=PromptKeys()
 /**
  * A prompt shows: the game lets go of what was held and gets no input until it closes, as for the overlay.
  * A remote Back already down stays held, so its release is swallowed instead of answering a prompt it never saw.
  */
 override fun promptShown(){typing=false;keysReset();input.clear();setInputEnabled(false)}
 override fun promptClosed(){if(menu)return;inputReset();input.clear();setInputEnabled(phase is Phase.Playing)}
 /** Closing the overlay or regaining focus gives the game no input while a prompt shows. */
 override fun inputGate()=!prompting
 override fun stopped(){promptKeys.clear();super.stopped()}
 /** The keyboard opened: the game lets go of what was held; the controller drives the keyboard until it closes. */
 override fun typingStarted(){keysReset();input.clear();inputChanged(now=true)}

 // Input from the activity. Returns true when the stream used it.
 private val combo=ComboHold(COMBO)
 private val comboMenu=Runnable{if(combo.due(input::anyPadHolds))openMenu()}
 // The buttons still reach the game while held, as for Select + Start.
 private val keysCombo=ComboHold(TypingKeys.COMBO)
 private val comboKeyboard=Runnable{if(keysCombo.due(input::anyPadHolds))openKeyboard()}
 private fun updateCombo(){
  combo.update(input::anyPadHolds)?.let{ui.removeCallbacks(comboMenu);if(it)ui.postDelayed(comboMenu,1000)}
  keysCombo.update(input::anyPadHolds)?.let{ui.removeCallbacks(comboKeyboard);if(it)ui.postDelayed(comboKeyboard,1000)}
 }
 private val guide=GuideHold{SystemClock.uptimeMillis()}
 private val back=RemoteBack()
 /** The controller whose key came last, also to the open overlay: the overlay's Guide button taps from it. */
 private var lastPad:KeyEvent?=null
 /** Buttons are mapped per controller in [InputCapture]; a remote's Back is not a controller button and reaches the overlay. */
 fun key(e:KeyEvent):Boolean {
  if(!active)return false
  val bit=input.padBit(e)
  if(bit>=0)lastPad=e
  // The remote's Back opens the overlay here, not through Compose ([RemoteBack]).
  if(e.keyCode==KeyEvent.KEYCODE_BACK&&bit<0)when(back.key(e.action==KeyEvent.ACTION_DOWN,e.repeatCount,e.isCanceled,!menu&&!prompting&&phase !is Phase.Asking&&phase !is Phase.LauncherNeeded)){
   RemoteBack.Action.OPEN->{openMenu();return true}
   RemoteBack.Action.SWALLOW->return true
   RemoteBack.Action.PASS->Unit
  }
  // Guide (the Xbox or PS button): released within a second it opens the overlay, held longer it taps Guide to the game at the second; the press itself never reaches the game.
  if(bit==PadBit.GUIDE){
   // A release Android cancelled is no release of a hold: nothing goes to the game.
   if(e.isCanceled){guide.reset();return true}
   if(guide.fresh(e.action==KeyEvent.ACTION_DOWN,e.repeatCount,e.downTime))when(guide.key(e.action==KeyEvent.ACTION_DOWN,menu).also{
    // Evidence for a Guide press that does the wrong thing: few and never a secret.
    input.note("guide down=${e.action==KeyEvent.ACTION_DOWN} device=${e.deviceId} repeat=${e.repeatCount} flags=0x${Integer.toHexString(e.flags)} menu=$menu phase=${phase::class.simpleName} does=$it")}){
    GuideHold.Action.OPEN->openMenu()
    GuideHold.Action.CLOSE->closeMenu()
    else->if(e.action==KeyEvent.ACTION_DOWN){guideFrom=e;ui.removeCallbacks(guideDue);ui.postDelayed(guideDue,GuideHold.LONG_MS)}
   }
   return true
  }
  // Only a playing stream takes the controller; while starting, B still reaches Back (the overlay).
  if(phase !is Phase.Playing||menu)return false
  // The soft keyboard shows: the controller's keys are the activity's ([TypingKeys]), the game gets none.
  if(typing&&bit>=0)return false
  if(bit>=0)when(promptKeys.route(prompting,e.deviceId,e.keyCode,e.action==KeyEvent.ACTION_DOWN)){
   PromptKeys.Route.PROMPT->return false
   PromptKeys.Route.SWALLOW->return true
   PromptKeys.Route.GAME->Unit
  }
  // A remote's key or a synthesized d-pad key reaches the prompt as it is.
  if(prompting)return false
  if(!input.key(e))return false
  if(e.repeatCount>0)return true
  updateCombo()
  if(!seatDriverPad(e.deviceId))pick(e.device)
  inputChanged(now=true);return true
 }
 fun motion(e:MotionEvent):Boolean {
  if(e.isFromSource(InputDevice.SOURCE_JOYSTICK)){
   val pushed=NAV_AXES.any{kotlin.math.abs(e.getAxisValue(it))>=0.5f}
   if(overlayStick.blocks(e.deviceId,pushed,menu||prompting||typing))return true
  }
  // While a prompt or the keyboard shows, Android turns the stick and the hat into d-pad keys that move on it.
  if(phase !is Phase.Playing||menu||prompting||typing)return false
  if(input.motion(e)){if(!seatDriverPad(e.deviceId))pick(e.device);inputChanged();return true}
  return false
 }
 /**
  * The overlay's Guide button row: the overlay closes, then the game gets one Guide tap from the controller that
  * pressed the row, else the first attached one. A restart prompt comes first, as for Keyboard ([closeThen]).
  */
 /** The launcher intent came while a game plays: see [GuideHold.relaunch]. */
 fun relaunched(){if(active&&guide.relaunch(menu)==GuideHold.Action.OPEN){input.note("guide relaunch opens");openMenu()}}
 private var guideFrom:KeyEvent?=null
 /** Guide still held [GuideHold.LONG_MS] after the press: the game gets the tap. */
 private val guideDue=Runnable{val e=guideFrom;if(e!=null&&guide.due()==GuideHold.Action.TO_GAME){input.note("guide held goes to the game");guideTap(e.deviceId,e.source)}}
 fun guideButton()=closeThen{
  val pad=lastPad
  guideTap(pad?.deviceId?:input.driverPads.keys.firstOrNull()?:joystick()?:-1,pad?.source?:InputDevice.SOURCE_GAMEPAD)
 }
 private fun joystick()=InputDevice.getDeviceIds().firstOrNull{InputDevice.getDevice(it)?.let{d->isStreamPad(d)}==true}
 /** A controller is attached (one that pressed a key, a pad of the USB driver, or a joystick device): the overlay shows its Guide button row. */
 val hasPad get()=lastPad!=null||input.driverPads.isNotEmpty()||joystick()!=null
 /** An unplugged controller no longer sends the row's Guide. */
 override fun deviceRemoved(id:Int){overlayStick.deviceRemoved(id);if(lastPad?.deviceId==id)lastPad=null;super.deviceRemoved(id);updateCombo()}
 /** One Guide tap to the game from controller [deviceId], as its own key events would press it (also a pad of the USB driver). */
 private fun guideTap(deviceId:Int,source:Int){
  if(phase !is Phase.Playing||menu||watching||typing)return
  fun press(down:Boolean){
   val e=KeyEvent(0,0,if(down)KeyEvent.ACTION_DOWN else KeyEvent.ACTION_UP,KeyEvent.KEYCODE_BUTTON_MODE,0,0,deviceId,0,0,source)
   input.key(e);if(down&&!seatDriverPad(deviceId))pick(e.device)
   inputChanged(now=true)
  }
  press(true);ui.postDelayed({press(false)},GUIDE_TAP_MS)
 }
 private companion object {
  /** Long enough that the press reaches the host as its own input state (50 Hz); as the phone's. */
  const val GUIDE_TAP_MS=60L
  const val COMBO=1 shl PadBit.SELECT or (1 shl PadBit.START);val NAV_AXES=intArrayOf(MotionEvent.AXIS_X,MotionEvent.AXIS_Y,MotionEvent.AXIS_HAT_X,MotionEvent.AXIS_HAT_Y) }
}
