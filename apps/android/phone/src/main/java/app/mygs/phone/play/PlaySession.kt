package app.mygs.phone.play

import app.mygs.core.virtual.ControllerChoice
import app.mygs.core.virtual.OnScreen
import app.mygs.core.virtual.VirtualController
import app.mygs.receiver.Capabilities
import app.mygs.receiver.ControllerType
import app.mygs.receiver.ControllerLane
import app.mygs.receiver.InputCapture
import app.mygs.receiver.PadBit
import app.mygs.receiver.Source
import app.mygs.receiver.VirtualPad
import app.mygs.receiver.neutralState
import org.json.JSONException
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import org.json.JSONObject

/**
 * One play session's input rules on the phone, on the main thread (the lane and [ControllerChoice] are single-thread):
 * the input gate (the old app's MygsStreamLifecycle rule) and the touch controller seated through [lane].
 * Input flows only while [allowed]; closing the gate sends a neutral state first, reopening it starts from nothing
 * held, so what was pressed while away is never replayed. Leaving the screen or losing audio focus also mutes.
 * [capture] is the lock the on-screen controller holds while it writes [pad].
 */
class PlaySession(private val port:Port,val capture:InputCapture,val lane:ControllerLane,private val clock:()->Long={android.os.SystemClock.uptimeMillis()}) {
 /** The stream this session drives: the phone's [app.mygs.core.stream.StreamPlayer]. */
 interface Port {
  val sessionId:String?
  fun send(json:String):Boolean
  fun input(enabled:Boolean)
  fun mute(muted:Boolean)
  fun refreshPadSlots(released:Int?){}
 }
 /** The on-screen controller's state, sent while the active controller is virtual. */
 val pad=VirtualPad()
 var choice:ControllerChoice?=null;private set
 /** The on-screen controller shows: the active controller is the virtual one. */
 var showing by mutableStateOf(false);private set
 /** The virtual controller that plays when one does (kept while a pad plays, so its layout can fade out); null before [begin]. */
 var virtual by mutableStateOf<VirtualController?>(null);private set
 /** The phone can still use the layout's gyro while the layout is hidden. */
 var padMotion by mutableStateOf(false);private set
 /** On / Off / Auto for this game: Settings' at [begin], then the panel's. */
 var onScreen by mutableStateOf(OnScreen.AUTO);private set

 private var attached=false
 private var streaming=false
 /** The play screen is in the foreground (not Home, another app or a call). */
 var shown by mutableStateOf(false);private set
 var focused=false;set(v){field=v;update()}
 var surface=false;set(v){field=v;update()}
 var panelOpen=false;set(v){field=v;update()}
 /** False while another app holds audio focus. */
 var audio=true;set(v){field=v;update()}
 /** In a picture-in-picture window: the picture and the sound go on, input does not. */
 var pip by mutableStateOf(false);private set
 fun pip(on:Boolean){pip=on;update()}
 val allowed get()=attached&&streaming&&shown&&focused&&surface&&!panelOpen&&audio&&!pip

 private var open=false
 private var muted:Boolean?=null
 private data class Touch(val slot:Int,val type:ControllerType,val caps:Capabilities)
 private var touch:Touch?=null
 private var needsSeat=false
 /** Arrival replies follow send order, including retries and arrivals that touch has since left. */
 private val arrivals=ArrayDeque<Pair<Int,Long>>()
 private var waiting=false
 /** The waiting arrival reached the send queue, and when; when the controller was first asked for. */
 private var sent=false;private var sentAt=0L;private var askedAt=0L
 /** The host has not seated the controller: it refused it, or gave no answer within [STUCK_MS]. The play screen says so. */
 var notSeated by mutableStateOf(false);private set

 /** A new stream with [choice] deciding its controller. */
 fun begin(choice:ControllerChoice){
  this.choice=choice;choice.drain();showing=choice.showing;virtual=choice.virtual;onScreen=choice.setting
  attached=false;streaming=false;waiting=false;arrivals.clear();notSeated=false;lane.leave();touch=null;needsSeat=false
  source();update()
 }
 /** The stream stopped: nothing is attached until the next [begin]. */
 fun stopped(){capture.aim=null;padMotion=false;attached=false;streaming=false;waiting=false;arrivals.clear();notSeated=false;lane.leave();touch=null;needsSeat=false;update()}
 /** Home, another app or a call: neutral, then the gate closes and the sound mutes. */
 fun background(){shown=false;update()}
 fun foreground(){shown=true;update()}

 /** A controller plays (not Keyboard & mouse, not none): the panel offers its Guide button. */
 val hasGuide get()=choice?.let{it.typeOf(it.active)}!=null
 /** The playing physical controller's device; null while the on-screen controller plays. */
 val padId get()=(choice?.active as? ControllerChoice.Active.Physical)?.deviceId
 /** Buttons the panel's Guide button holds on the on-screen controller, kept beside [pad]: the on-screen controller rewrites [pad] whole. */
 var extra=0;private set
 /** Guide on the on-screen controller's state, for the panel's Guide button: a layout need not draw one. */
 fun virtualGuide(down:Boolean)=synchronized(capture){val b=1 shl PadBit.GUIDE;extra=if(down)b else 0;pad.buttons=if(down)pad.buttons or b else pad.buttons and b.inv()}

 /** On reserves player one for the touch gamepad. Auto only uses it while there are no pads. */
 val firstPadSlot get()=if(onScreen==OnScreen.ON&&virtual?.kind?.type!=null)1 else 0

 fun swaps(){
  choice?.drain()
  showing=choice?.showing==true
  choice?.let{virtual=it.virtual;onScreen=it.setting}
  source()
  capture.slots?.takeIf{it.firstSlot!=firstPadSlot}?.let{slots->
   val released=slots.setFirstSlot(firstPadSlot)
   if(firstPadSlot==1)syncTouch() else padsChanging()
   port.refreshPadSlots(released)
  }
  syncTouch()
 }

 private fun touchController():Touch? {
  val v=virtual?.takeIf{showing}?:return null
  val type=v.kind.type?:return null
  val slot=if(choice?.combined==true)capture.slots?.afterPads()?:return null else 0
  if(capture.slots?.holds(slot)==true)return null
  return Touch(slot,type,ControllerChoice.capabilities(v)?:return null)
 }

 /** Stop sending the old touch state before a physical pad can take that slot. */
 fun padsChanging(){
  val next=touchController()
  if(next==touch)return
  if(lane.live)neutral()
  lane.leave();waiting=false;notSeated=false
  touch=next;needsSeat=next!=null
 }
 fun syncTouch(){
  padsChanging()
  if(attached&&needsSeat){needsSeat=false;askedAt=clock();arrive()}
 }

 /** The panel's On / Off / Auto: lasts for this game (Settings keeps its own). */
 fun onScreen(s:OnScreen){choice?.setOnScreen(s);swaps()}
 /** The panel's controller pick; another kind arrives as a new controller. */
 fun pick(vc:VirtualController){choice?.pick(vc);swaps()}
 /** Back from the layout editor: the playing controller takes its saved changes. */
 fun refresh(all:List<VirtualController>){
  val v=virtual?:return
  all.firstOrNull{it.id==v.id}?.takeIf{it!=v}?.let(::pick)
 }

 /** Every control reply of the stream, after the player handled it. */
 fun replied(r:JSONObject){
  val action=r.optString("mygs_action")
  r.optString("media_state").takeIf{it.isNotEmpty()}?.let{streaming=it=="streaming"}
  val promoted=action=="screen_role"&&r.optString("role")=="lead"&&!attached&&port.sessionId!=null
  if(r.optBoolean("ok")&&(action=="stream"&&!r.isNull("session_id")||promoted)){
   attached=true;lane.leave();waiting=false;touch=null;needsSeat=false;syncTouch()
  }
  if(action=="controllers"){
   val arrival=arrivals.removeFirstOrNull()
   if(waiting&&arrival?.first==lane.slot&&arrival.second==lane.generation){
    waiting=false
    try{if(r.optBoolean("ok"))lane.accepted(r) else lane.leave()}catch(_:JSONException){lane.leave()}
    notSeated=lane.emulator==null
   }
  }
  update()
 }

 private fun source(){
  val c=choice
  padMotion=c?.active is ControllerChoice.Active.Physical&&!c.combined&&usesMotion(c.virtual)
  val aim=padId?.takeIf{padMotion}?.let{it to pad}
  synchronized(capture){
   capture.source=if(showing)Source.Virtual(pad) else Source.Physical()
   capture.aim=aim
  }
 }
 /** Sends the touch controller arrival and waits for its reply. */
 private fun arrive(retry:Boolean=false){
  val (slot,type,caps)=touch?:return
  if(lane.slot!=slot)lane.moveTo(slot)
  val generation=if(retry)lane.generation else capture.slots?.nextGeneration(slot)?:lane.generation+1
  waiting=true
  sent=port.send(lane.arrive(type,caps,generation).toString());sentAt=clock()
  if(sent)arrivals.addLast(slot to generation)
 }
 /** Each input tick: an arrival the queue refused goes again at once, one without an answer every [RETRY_MS]. */
 fun tick(){
  syncTouch()
  if(!attached||!waiting)return
  val now=clock()
  if(!sent||now-sentAt>=RETRY_MS)arrive(retry=true)
  if(now-askedAt>=STUCK_MS)notSeated=true
 }
 private companion object { const val RETRY_MS=1000L;const val STUCK_MS=3000L }
 private fun neutral(){port.sessionId?.let{port.send(JSONObject().put("type","input").put("session_id",it).put("state",neutralState(lane,capture.slots)).toString())}}

 /** A new receiver session starts with input on and the sound up: it gets the gate and the mute as they are now. */
 fun resend(){open=allowed;port.input(open);val m=!(shown&&audio);muted=m;port.mute(m)}

 private fun update(){
  val now=allowed
  if(now!=open){
   open=now
   if(!now)neutral()
   // Held buttons, keys and moves from before are dropped either way: nothing is replayed.
   capture.clear();synchronized(capture){pad.neutral();extra=0}
   port.input(now)
  }
  val mute=!(shown&&audio)
  if(mute!=muted){muted=mute;port.mute(mute)}
 }
}
