package app.mygs.phone.play

import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import app.mygs.core.settings.ClientSettings
import app.mygs.core.stream.Phase
import app.mygs.core.stream.StreamPlayer
import app.mygs.receiver.ControllerLane
import app.mygs.receiver.HapticRouter
import app.mygs.receiver.HapticSettings
import app.mygs.receiver.InputCapture
import app.mygs.receiver.OverlayStickGuard
import app.mygs.receiver.PadBit
import app.mygs.receiver.capabilitiesOf
import app.mygs.receiver.controllerTypeOf
import app.mygs.receiver.stableIdentity
import app.mygs.receiver.isStreamPad
import org.json.JSONObject
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/** Settings' Flip A/B and Stick deadzone for the phone's attached controllers, read at each play and join; the TV sets neither. */
fun padSettings(capture:InputCapture,s:ClientSettings){capture.swapFaceButtons=s.swapFaceButtons;capture.swapMouseButtons=s.swapMouseButtons;capture.reverseScroll=s.reverseScroll;capture.deadZone=s.deadzone/100f;capture.directTouch=s.touchMode=="direct";capture.touchSensitivity=s.touchSensitivity/100f}

/**
 * The phone's stream: a [StreamPlayer] whose input goes through one [PlaySession] (its gate and its one
 * touch controller lane). Physical controller events go to their own slots.
 * Guide, Start+Select and the phone's Back open and close the in-game panel ([PanelOpen]); while it is open the
 * gate is closed and pad keys and sticks reach the panel's focus instead.
 */
class PhonePlayer(private val router:HapticRouter,wanted:()->JSONObject,installId:String,saved:()->ClientSettings?={null}):StreamPlayer(router,wanted,saved),PlaySession.Port,OnScreenPort {
 val session=PlaySession(this,input,ControllerLane(stableIdentity(installId,"phone-controller")))
 /** Runs on the main thread after the stream stopped and nothing new started. */
 var ended:()->Unit={}
 init{lane=session.lane;input.keyboardTap={openKeyboard()}}
 /** Settings' vibration choices, read at each start. */
 fun haptics(settings:HapticSettings,strength:Float){router.settings=settings;router.strength=strength}
 /** Test vibration in the panel: a short pulse where the game's rumble would play. */
 fun testVibration()=router.test()
 /** A press on an on-screen control that asks for a vibration tick. */
 override fun tick()=router.tick(12)
 /** The on-screen controller shows: the phone is the controller, so Controller and Both vibration play on the phone. */
 override fun phoneIsController(on:Boolean){router.phoneIsController=on}
 /** Runs on each input tick, before the snapshot goes out (the on-screen controller drops a stale gyro here). */
 override var inputTick:()->Unit={}
 override val capture get()=session.capture
 override val pad get()=session.pad
 override val extra get()=session.extra
 override val virtual get()=session.virtual
 override val showing get()=session.showing
 override val padMotion get()=session.padMotion
 override val shown get()=session.shown
 override fun changed(now:Boolean)=inputChanged(now)

 override val sessionId get()=streamSessionId
 override fun send(json:String)=command(json)
 override fun input(enabled:Boolean)=setInputEnabled(enabled)
 override fun mute(muted:Boolean)=setMuted(muted)
 override val firstPadSlot get()=session.firstPadSlot
 override fun padAssigned()=session.padsChanging()
 override fun refreshPadSlots(released:Int?)=requeuePhysicalPads(released)
 override fun replied(r:JSONObject)=session.replied(r)
 override fun stopped(){session.stopped();panelKeys.reset();ui.post{if(!active)ended()}}
 override val phoneRumbleDevice get()=session.padId.takeUnless{session.showing}
 override fun inputGate()=session.allowed
 override fun sessionCreated()=session.resend()
 override fun ticked(){session.tick();inputTick()}
 override fun inputReset(){session.panelOpen=menu;overlayStick.reset()}
 private val overlayStick=OverlayStickGuard()

 private val panelKeys=PanelOpen{android.os.SystemClock.uptimeMillis()}
 /** The panel opened from a controller: its focus starts on the first row even in touch mode. */
 var panelByPad by mutableStateOf(false);private set
 /** Opens the in-game panel (edge handle, Back, Guide, Start+Select). */
 fun openPanel(byPad:Boolean=false){panelByPad=byPad;openMenu()}
 /** Back in the open panel: closes its open list and returns true, else false and the panel closes. Set by the panel. */
 var panelBack:()->Boolean={false}

 /**
  * Returns true when the stream used the key. A controller's keys never reach the screens while playing, except
  * while the in-game panel is open: then they move its focus (false). Panel keys come first ([PanelOpen]).
  */
 fun key(e:KeyEvent):Boolean {
  if(phase !is Phase.Playing)return false
  session.swaps()
  val bit=input.padBit(e)
  val code=when(bit){PadBit.GUIDE->KeyEvent.KEYCODE_BUTTON_MODE;PadBit.START->KeyEvent.KEYCODE_BUTTON_START;PadBit.SELECT->KeyEvent.KEYCODE_BUTTON_SELECT;else->e.keyCode}
  if(code in PANEL_KEYS&&(code==KeyEvent.KEYCODE_BACK||bit>=0)){
   if(e.repeatCount>0)return true
   panelKeys.open=menu
   when(panelKeys.key(code,e.action==KeyEvent.ACTION_DOWN,e.deviceId)){
    PanelOpen.Action.OPEN->{openPanel(byPad=bit>=0);return true}
    PanelOpen.Action.CLOSE->{if(code!=KeyEvent.KEYCODE_BACK||!panelBack())closeMenu();return true}
    PanelOpen.Action.GUIDE_TO_GAME->{guideTap(e);return true}
    PanelOpen.Action.SWALLOW->return true
    PanelOpen.Action.NONE->{}
   }
  }
  val pad=bit>=0
  if(menu)return false
  if(!session.allowed)return pad
  if(!input.key(e))return false
  if(e.repeatCount>0)return true
  if(pad)pick(e.device)
  inputChanged(now=true);return true
 }
 fun motion(e:MotionEvent):Boolean {
  val pad=e.isFromSource(InputDevice.SOURCE_JOYSTICK)
  if(pad){
   val pushed=NAV_AXES.any{kotlin.math.abs(e.getAxisValue(it))>=0.5f}
   if(overlayStick.blocks(e.deviceId,pushed,menu))return true
  }
  if(phase !is Phase.Playing)return false
  session.swaps()
  // Open, the panel gets the sticks: Android turns them into D-pad keys for its focus.
  if(menu)return false
  if(!session.allowed)return pad
  if(!input.motion(e))return false
  if(pad)pick(e.device)
  inputChanged();return true
 }

 /** A finger on the play screen while the on-screen controller is hidden: the trackpad ([app.mygs.receiver.TrackpadGesture]). */
 fun touch(e:MotionEvent,width:Int,height:Int):Boolean {
  if(phase !is Phase.Playing||menu||!session.allowed)return false
  if(!input.touch(e,width,height))return false
  inputChanged(now=e.actionMasked!=MotionEvent.ACTION_MOVE);return true
 }
 /** A long Guide: the game gets a Guide tap from the playing controller. [up] is the release. */
 private fun guideTap(up:KeyEvent){
  if(!session.allowed||!seat(up.device))return
  input.key(KeyEvent.changeAction(up,KeyEvent.ACTION_DOWN));inputChanged(now=true)
  ui.postDelayed({input.key(up);inputChanged(now=true)},GUIDE_TAP_MS)
 }
 /**
  * The panel's Guide button row: the panel closes, then the game gets one Guide tap from the playing controller,
  * the on-screen one when no physical one plays. A restart prompt comes first, as for Keyboard ([closeThen]).
  */
 fun guideButton(){
  if(!session.hasGuide)return
  closeThen(::guideRowTap)
 }
 private fun guideRowTap(){
  if(!session.allowed)return
  val id=session.padId
  val press={down:Boolean->
   if(id==null)session.virtualGuide(down)
   else input.key(KeyEvent(0,0,if(down)KeyEvent.ACTION_DOWN else KeyEvent.ACTION_UP,KeyEvent.KEYCODE_BUTTON_MODE,0,0,id,0,0,InputDevice.SOURCE_GAMEPAD))
   inputChanged(now=true)
  }
  press(true);ui.postDelayed({press(false)},GUIDE_TAP_MS)
 }
 private companion object {
  val NAV_AXES=intArrayOf(MotionEvent.AXIS_X,MotionEvent.AXIS_Y,MotionEvent.AXIS_HAT_X,MotionEvent.AXIS_HAT_Y)
  val PANEL_KEYS=setOf(KeyEvent.KEYCODE_BUTTON_MODE,KeyEvent.KEYCODE_BUTTON_START,KeyEvent.KEYCODE_BUTTON_SELECT,KeyEvent.KEYCODE_BACK)
  /** Long enough that the press reaches the host as its own input state (50 Hz). */
  const val GUIDE_TAP_MS=60L
 }

 /** A controller connected or changed: it can become the one controller. */
 fun padAdded(device:InputDevice){
  if(!isStreamPad(device))return
  session.choice?.physicalConnected(device.id,controllerTypeOf(device.vendorId,device.productId),capabilitiesOf(device))
  session.swaps();seat(device);session.syncTouch()
 }
 fun padGone(id:Int){overlayStick.deviceRemoved(id);panelKeys.deviceRemoved(id);session.choice?.physicalGone(id);deviceRemoved(id);session.swaps()}
}
