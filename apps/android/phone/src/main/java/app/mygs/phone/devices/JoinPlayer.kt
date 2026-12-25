package app.mygs.phone.devices

import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import app.mygs.receiver.capabilitiesOf
import app.mygs.receiver.controllerTypeOf
import app.mygs.ui.isPad
import app.mygs.ui.localPads
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.mygs.core.hosts.PairedHost
import app.mygs.core.join.AttachNative
import app.mygs.core.join.JoinSession
import app.mygs.core.join.JoinState
import app.mygs.core.join.NativeAttach
import app.mygs.core.join.Roster
import app.mygs.core.virtual.ControllerChoice.Active
import app.mygs.core.virtual.VirtualController
import app.mygs.phone.play.OnScreenPort
import app.mygs.receiver.ControllerLane
import app.mygs.receiver.HapticRouter
import app.mygs.receiver.HapticSettings
import app.mygs.receiver.InputCapture
import app.mygs.receiver.PadBit
import app.mygs.receiver.Source
import app.mygs.receiver.TouchMode
import app.mygs.receiver.VirtualPad
import app.mygs.receiver.padHaptics
import app.mygs.receiver.stableIdentity
import org.json.JSONObject
import app.mygs.ui.LocalPad

/**
 * The phone joined to a host's running game as one controller ([JoinSession]), on the main thread: every 20 ms it reads
 * the native events and sends the controller's state. A physical pad plays only from its own device; Guide held for
 * 2 s leaves (as the desktop's Home hold) and never reaches the game. The capture sends no keys, mouse or touches.
 * The lane's identity is the stream's, so the host seats the phone as the same player.
 */
class JoinPlayer(
 private val router:HapticRouter,installId:String,
 private val connect:(PairedHost,String)->AttachNative={h,i->NativeAttach(h.address,h.certificate,i)},
 private val pads:()->List<LocalPad> = ::localPads,
):OnScreenPort {
 private val ui=Handler(Looper.getMainLooper())
 private val lane=ControllerLane(stableIdentity(installId,"phone-controller"))
 override val capture=InputCapture().apply{touchMode=TouchMode.OFF}
 override val pad=VirtualPad()
 var session by mutableStateOf<JoinSession?>(null);private set
 /** The host and the game being joined. */
 var host by mutableStateOf<PairedHost?>(null);private set
 var roster by mutableStateOf<Roster?>(null);private set
 /** Why the last join ended, for the join screen; null after Leave or a quiet end. */
 var message by mutableStateOf<String?>(null)
 /** The physical pad's name while one plays. */
 var padName by mutableStateOf<String?>(null);private set
 /** Runs on the main thread once a join ended; [message] says why. */
 var ended:()->Unit={}
 /** Runs on the main thread with each controller that starts playing, the first one too: the screen stays on for the on-screen one. */
 var picked:(Active)->Unit={}
 override var shown by mutableStateOf(true);private set
 override var inputTick:()->Unit={}

 val active get()=session?.state.let{it!=null&&it !is JoinState.Ended}
 override val virtual get()=session?.virtual
 override val showing get()=active&&virtual!=null
 override fun phoneIsController(on:Boolean){router.phoneIsController=on}
 override fun tick()=router.tick(12)
 override fun changed(now:Boolean){if(now)send()}

 /** The last virtual controller picked: Auto falls back to it when the playing pad goes away. */
 var lastVirtual:VirtualController?=null;private set
 /** Counts pads connecting and going away, so the pick lists refresh. */
 var padsVersion by mutableIntStateOf(0);private set

 /** Opens the connection and joins with [pick] ([fallback]: the virtual one Auto falls back to); false when the host record cannot be used. */
 fun start(host:PairedHost,roster:Roster,pick:Active,fallback:VirtualController,haptics:HapticSettings,strength:Float):Boolean {
  if(active)return false
  val native=runCatching{connect(host,roster.instance!!)}.getOrElse{message="${host.name} is offline";return false}
  this.host=host;this.roster=roster;message=null
  router.settings=haptics;router.strength=strength;router.begin(roster.instance!!)
  val s=JoinSession(native,lane,::feedback)
  pads().forEach{p->InputDevice.getDevice(p.deviceId)?.let{d->s.padAdded(d.id,controllerTypeOf(d.vendorId,d.productId),capabilitiesOf(d))}}
  s.join(pick,fallback)
  session=s;applied=null;sync()
  if(!open)s.background()
  ui.post(loop)
  return true
 }
 /** Another controller mid-game, by hand; it plays as the same player. */
 fun swap(pick:Active,fallback:VirtualController){session?.swap(pick,fallback);sync()}
 fun leave(message:String?=null){session?.leave();finish(message)}

 private var started=true;private var focused=true;private var open=true
 /** Home, the lock screen or another app: neutral, and the join stays. */
 fun background(){started=false;gate()}
 fun foreground(){started=true;gate()}
 /** The window lost focus (a call, the shade) or got it back: input stops with a neutral state, and nothing held before plays again. */
 fun focus(on:Boolean){focused=on;gate()}
 private fun gate(){
  shown=started
  val now=started&&focused
  if(now==open)return
  open=now
  if(now){release();session?.foreground()} else {session?.background();release()}
 }

 /** A pad connected or changed: while joined on Auto it takes over. */
 fun padAdded(device:InputDevice){
  if(device.isVirtual||!isPad(device.sources))return
  padsVersion++
  session?.padAdded(device.id,controllerTypeOf(device.vendorId,device.productId),capabilitiesOf(device));sync()
 }
 /** A pad unplugged lets go of what it held; the playing one gives way to the virtual one. */
 fun padGone(id:Int){capture.deviceRemoved(id);padsVersion++;session?.padGone(id);sync()}

 private var applied:Active?=null
 /** The capture, the pad name and vibration follow the controller playing now. */
 private fun sync(){
  val pick=session?.pick?:return
  if(pick==applied)return
  applied=pick
  release()
  (pick as? Active.Virtual)?.let{lastVirtual=it.vc}
  val device=(pick as? Active.Physical)?.let{InputDevice.getDevice(it.deviceId)}
  capture.source=if(pick is Active.Virtual)Source.Virtual(pad) else Source.Physical((pick as? Active.Physical)?.deviceId)
  padName=device?.name
  router.phoneIsController=pick is Active.Virtual
  router.replaceController(device?.let{"${it.id}:${it.descriptor}"},device?.let(::padHaptics))
  picked(pick)
 }
 private fun release(){capture.clear();synchronized(capture){pad.neutral()};ui.removeCallbacks(leaveHold)}
 private fun feedback(f:JSONObject){
  runCatching{if(f.optString("kind")=="rumble")router.rumble(f.getInt("strong"),f.getInt("weak"),f.getLong("duration_ms"),router.generation,SystemClock.elapsedRealtime()) else router.feedback(f,router.generation,SystemClock.elapsedRealtime())}.onFailure{router.cancel()}
 }
 private fun send(){
  val s=session?:return
  inputTick()
  s.input(capture.snapshot(lane))
 }
 private val loop=object:Runnable{override fun run(){
  ui.removeCallbacks(this)
  val s=session?:return
  s.poll()
  (s.state as? JoinState.Ended)?.let{finish(it.message);return}
  send()
  ui.postDelayed(this,20)
 }}
 private fun finish(message:String?){
  ui.removeCallbacks(loop);release()
  if(session==null)return
  session=null;applied=null;padName=null;this.message=message
  router.stop();router.phoneIsController=false;router.replaceController(null,null)
  ended()
 }

 /** The join sheet is open: the playing pad lets go and its keys and sticks move through the sheet instead of the game. */
 var menu=false;set(v){if(v!=field){field=v;release();send()}}
 private fun physical()=session?.pick as? Active.Physical
 private fun takes(deviceId:Int)=physical()?.let{deviceId<0||it.deviceId==deviceId}==true
 /** True when the join used the key: a playing pad's keys reach the game only, Guide held 2 s leaves. */
 fun key(e:KeyEvent):Boolean {
  if(!active||physical()==null||menu)return false
  val bit=capture.padBit(e)
  if(bit<0)return false
  if(!takes(e.deviceId))return true
  if(bit==PadBit.GUIDE){
   if(e.repeatCount==0){if(e.action==KeyEvent.ACTION_DOWN)ui.postDelayed(leaveHold,LEAVE_HOLD_MS) else ui.removeCallbacks(leaveHold)}
   return true
  }
  if(capture.key(e)&&e.repeatCount==0)send()
  return true
 }
 fun motion(e:MotionEvent):Boolean {
  if(!active||physical()==null||menu||!e.isFromSource(InputDevice.SOURCE_JOYSTICK))return false
  if(takes(e.deviceId)&&capture.motion(e))send()
  return true
 }
 private val leaveHold=Runnable{leave()}
 private companion object { const val LEAVE_HOLD_MS=2000L }
}

/** The virtual controllers a join can play: one with a controller kind that keeps a control without keys and mouse. */
fun joinableControllers(all:List<VirtualController>)=all.filter{it.kind.type!=null&&it.forJoin().controls.isNotEmpty()}
