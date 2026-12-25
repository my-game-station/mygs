package app.mygs.core.stream

import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.InputDevice
import android.view.Surface
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.mygs.receiver.MygsReceiverSession
import app.mygs.receiver.Allowed
import app.mygs.receiver.AndroidHaptics
import app.mygs.receiver.Capabilities
import app.mygs.receiver.ControllerType
import app.mygs.receiver.HapticActuator
import app.mygs.receiver.HapticRouter
import app.mygs.receiver.InputCapture
import app.mygs.receiver.PadSlots
import app.mygs.receiver.capabilitiesOf
import app.mygs.receiver.controllerTypeOf
import app.mygs.receiver.stableIdentity
import app.mygs.receiver.PlayingDisplay
import app.mygs.receiver.ReceiverTelemetry
import app.mygs.receiver.padHaptics
import org.json.JSONObject
import app.mygs.core.join.CloseWay
import app.mygs.core.hosts.*
import app.mygs.core.library.*
import app.mygs.core.settings.ClientSettings
import app.mygs.receiver.LatencyProfile
import app.mygs.receiver.PadBatteries
import app.mygs.receiver.PadSensors
import app.mygs.receiver.ControllerLane
import app.mygs.receiver.MicrophoneCapture
import app.mygs.core.library.LAUNCHER_OWN_COPY
import app.mygs.receiver.MAX_SLOTS
import app.mygs.receiver.LEGACY_SLOTS
import app.mygs.core.library.launcherNeeded
import app.mygs.receiver.isStreamPad

/**
 * One streaming session: launch or resume on a host, then play it fullscreen. Input is sent at
 * 50 Hz from the app's input events; the in-game overlay pauses input while it is open. The app
 * adds its own key rules (the TV's are TvPlayer).
 */
open class StreamPlayer(
 private val haptics:HapticRouter,
 /** What Settings asks of each attach now ([StreamSetup.attach]): bitrate, audio codec, error correction. */
 private val wanted:()->JSONObject={JSONObject()},
 /**
  * The playing settings as saved now (the phone's per-game view): this device's playback choices, the controller
  * seats and the restart values are read from it. Null where there is none (a test, a player without Settings).
  */
 private val saved:()->ClientSettings?={null},
) {
 /** What a restart launches with: the saved values, read by the app as it does for Play. */
 class Relaunch(val playingDisplay:JSONObject,val options:JSONObject?,val latency:LatencyProfile)
 var phase by mutableStateOf<Phase>(Phase.Idle);internal set
 var menu by mutableStateOf(false);private set
 /** The host's mouse mode (hold Start), from the optional `pad_mouse` field of its feedback. */
 var padMouse by mutableStateOf(false);private set
 var live by mutableStateOf<LiveOverlaySettings?>(null);private set
 /** The host's last `resolution.status` (resolution-follow-v1): the overlay's Resolution row follows it. Null from other hosts. */
 var resolution by mutableStateOf<ResolutionStatus?>(null);private set
 /** The question the host asked once ([ResolutionStatus.ask]): the size the game renders. Yes or No ([answerResolution]). */
 var resolutionQuestion:ResolutionStatus? get()=questionShown;private set(v){val was=prompting;questionShown=v;promptChanged(was)}
 private var questionShown by mutableStateOf<ResolutionStatus?>(null)
 /** An in-play prompt shows: the resolution question ([resolutionQuestion]). */
 val prompting get()=resolutionQuestion!=null
 private fun promptChanged(was:Boolean){if(prompting!=was){if(prompting)promptShown() else promptClosed()}}
 /** A prompt began to show; the TV gives the controller to it ([app.mygs.receiver.tv.TvPlayer]). The phone's prompt is a dialog of its own. */
 protected open fun promptShown(){}
 /** The last prompt closed. */
 protected open fun promptClosed(){}
 /** This session showed the question: a repeated ask is not shown again. */
 private var askedResolution=false
 val facts get()=display?.facts
 /** The last second of the stream, refreshed while the bar or the overlay shows. */
 var perf by mutableStateOf<PerfSample?>(null);private set
 /** The stream is attaching again with a new bitrate, audio codec or error correction; the game keeps running. */
 var reconnecting by mutableStateOf(false);private set
 /** The host's name, for the Stats tab. */
 var hostName by mutableStateOf("");private set
 /** The host's own figures, asked for with each [sample]; null until the host answers, or when it cannot. */
 var hostStats by mutableStateOf<HostStats?>(null);private set
 /** The host changes the video codec in place (live-format-v1): the overlay's Video codec applies now. */
 var liveCodec by mutableStateOf(false);private set
 /** What a restart of the running game would change ([app.mygs.core.panel.pendingRestart]); null before a start and without [saved]. A game left running keeps it for its resume. */
 var restart by mutableStateOf<PendingRestart?>(null);private set
 /** Set by the app before [start]: the saved values to launch with after [restartGame] closed the game. Null offers no restart. */
 var relaunch:(()->Relaunch?)?=null
 /**
  * Set by the app before [start]. Continuing a game another device plays asks with this device's own size and rate,
  * not a game's own values: the host refuses those as a different picture mode, and the device gives only the shape.
  */
 var handOver:((Int?)->Relaunch?)?=null
 /**
  * Set by the overlay: asked when it is about to close. True keeps it open, for its "Restart game to apply?"
  * prompt ([app.mygs.core.panel.restartPrompt]); Later then calls [closeMenu] again, Restart calls [restartGame].
  */
 var restartAsk:(()->Boolean)?=null
 /** This device may restart the game: it plays it (a viewer does not) and the app can launch it again. */
 val canRestart get()=phase is Phase.Playing&&!watching&&host!=null&&relaunch!=null
 /** This device may close the game; one that only watches leaves instead. */
 val canClose get()=!watching
 private var host:PairedHost?=null
 private var matrix=false
 /** What this session's playback was built with; a change rebuilds it with the reattach. */
 private var playback:StreamSetup.Playback?=null
 /** What [wanted] said at the last attach: its delivery choices are compared with what it says now. */
 private var attachedWith=JSONObject()
 /** The session whose callbacks count: one queued by an older session must not act on a newer one. */
 private var generation:Long?=null
 val input=InputCapture().apply{batteries=PadBatteries()}
 /** This device watches another device's game beside its screen (viewers-v1): picture and sound, no input. */
 var watching=false;private set
 /** This stream joined beside a lead (Watch or Join): its picture always fits with bars, also once it leads. */
 var joined=false;private set
 /** The screen's session id from the Watch reply: its input names it once the host says this screen leads. */
 private var watchSession:String?=null
 /** Each playing pad's own gyro and accelerometer, from its first event until it is unplugged or the stream stops. */
 private val padSensors=PadSensors{id,sample->input.padMotion(id,sample);inputChanged()}
 /** The phone's one controller lane: input then rides in `controllers[]`. Null on the TV, which seats physical controllers from slot 0. Set before [start]. */
 var lane:ControllerLane?=null
 private var slots:PadSlots?=null
 /** First slot for physical pads. The phone reserves slot 0 while touch is set to On. */
 protected open val firstPadSlot get()=0
 /** Reconcile a touch lane before a newly assigned pad can arrive. */
 protected open fun padAssigned(){}
 /** Who sent each `controllers` request still waiting for its reply, in send order: a pad's slot, or null for the app's own. */
 private val arrivals=ArrayDeque<Pair<Int,Long>?>()
 private var padArrivalBlocked=false
 protected val ui=Handler(Looper.getMainLooper())
 private var session:MygsReceiverSession?=null
 private var sessionId:String?=null
 private var launchRequest:JSONObject?=null
 private var wantStream=false
 private var wantedBitrate=0
 private var display by mutableStateOf<StreamSetup.SessionDisplay?>(null)
 /** The host and game [display] was made for. */
 private var displayOf:String?=null
 private var surface:Surface?=null
 @Volatile private var retiring:MygsReceiverSession?=null
 /** The host types text from the soft keyboard or the clipboard: it lists `text-input-v1` and takes keyboard input. */
 var canType by mutableStateOf(false);private set
 /** Settings' Microphone is on and RECORD_AUDIO is granted; the app sets it. Nothing is recorded while it says no. */
 @Volatile var microphoneAllowed:()->Boolean={false}
 private val microphone=MicrophoneCapture{frame->session?.microphone(frame)}
 /** The host lists `microphone-v1`. */
 private var microphoneHost=false
 /** Starts or stops recording; the app calls it when the permission is answered. */
 fun syncMicrophone(){if(MicrophoneCapture.wanted(true,microphoneAllowed(),microphoneHost&&session!=null&&!watching))microphone.start() else microphone.stop()}
 /** Raised to open the soft keyboard over the stream (app.mygs.ui.TextEntry). */
 var keyboardAsked by mutableStateOf(0);private set
 /**
  * The soft keyboard is open over the stream ([app.mygs.ui.TextEntry] sets it): on the TV the controller drives the
  * keyboard instead of the game. It clears when the overlay opens, the stream stops or the keyboard goes away, and never starts under the overlay.
  */
 var typing get()=typingState;set(v){if(v==typingState||v&&menu)return;typingState=v;if(v)typingStarted()}
 private var typingState by mutableStateOf(false)
 /** Typing began: the TV lets go of what the game holds ([app.mygs.receiver.tv.TvPlayer]). */
 protected open fun typingStarted(){}

 fun renderedFrameCount()=session?.telemetry()?.renderedFrames?:0L

 val active get()=phase is Phase.Starting||phase is Phase.Asking||phase is Phase.LauncherNeeded||phase is Phase.Playing

 /** [options] are the launch's own fields (`StreamSetup.launchOptions`); [latency] sizes this device's audio cushion. */
 fun start(host:PairedHost,title:Title,game:Game,playingDisplay:JSONObject,options:JSONObject?=null,latency:LatencyProfile=LatencyProfile.BALANCED,matrixDiagnostics:Boolean=false){
  stopSession()
  this.host=host;matrix=matrixDiagnostics
  // The host keeps the committed picture mode. A resume reuses the decoder offer and refreshes transport choices.
  val key="${host.id}/${game.id}"
  replied=false;attached=false
  display=display?.takeIf{game.running&&displayOf==key}?.also{it.request=StreamSetup.forResume(it.request,playingDisplay)}
   ?:StreamSetup.SessionDisplay(playingDisplay)
  note(key,game.running)
  displayOf=key;hostName=host.name
  phase=Phase.Starting(title,game,if(game.running)"Resuming" else "Starting")
  val listener=object:MygsReceiverSession.Listener{
   // A callback queued before this session was stopped must not act on a newer one.
   override fun onControl(generation:Long,json:String)=sessionControl(generation,json)
   override fun onFeedback(generation:Long,json:String){if(generation==this@StreamPlayer.generation)feedback(json)}
   override fun onError(generation:Long,message:String)=onError(generation,message,null)
   override fun onError(generation:Long,message:String,reason:String?)=sessionError(generation,message,reason)
  }
  val created=runCatching{MygsReceiverSession(host.address,host.certificate,listener,{ui.post(it)},latencyProfile=latency,matrixDiagnostics=matrixDiagnostics)}
   .getOrElse{return end("${host.name} is offline. ${ConnectStage.REACH_HOST.failure()}")}
  preparePadSlots()
  session=created;generation=created.generation;created.lane=lane;created.slots=slots
  sessionCreated()
  live=liveFor(created.generation)
  surface?.let{runCatching{created.setSurface(it)}}
  startRequest(game,playingDisplay,options)
  ui.post(inputTick)
 }
 /** Each game this device played, by host and game ([key]): what a restart of it would change, kept while it runs on. */
 private val restarts=HashMap<String,PendingRestart>()
 /** What a start of game [key] notes of the saved values, to tell later what changed. [running]: it kept running since it started. */
 private fun note(key:String?,running:Boolean){
  attachedWith=wanted();wantedBitrate=StreamSetup.bitrateMbps(attachedWith)
  playback=saved()?.let(StreamSetup.Playback::of)
  // A game that kept running runs with what it started with, also after another game played here; a new start uses the saved values.
  restart=key?.let{restarts[it]}?.takeIf{running}?:saved()?.let{PendingRestart(restartValues(it))}
  key?.let{k->restart?.let{restarts[k]=it}?:restarts.remove(k)}
 }
 /** "capture":"auto" lets an older host pick its GPU path; a current host ignores it. */
 private fun launchAction(game:String,playingDisplay:JSONObject,options:JSONObject?)=JSONObject().put("type","launch")
  .put("game",game).put("playing_display",playingDisplay).put("capture","auto")
  .also{launch->options?.keys()?.forEach{k->launch.put(k,options.get(k))}}
 internal fun startRequest(game:Game,playingDisplay:JSONObject,options:JSONObject?){
  val launch=launchAction(game.id,playingDisplay,options)
  launchRequest=launch
  wantStream=true
  if(game.running)send(JSONObject().put("type","resume"))
  else send(launch)
 }
 /** Watch the game another device plays ([Phase.Asking.canWatch]) instead of taking it over. */
 fun watch(){
  val prompt=phase as? Phase.Asking?:return
  if(!prompt.canWatch)return
  phase=Phase.Starting(prompt.title,prompt.game,"Connecting")
  launchRequest=null;wantStream=false;watching=true;joined=true
  send(watchRequest(display?.request,prompt.joinTarget))
 }
 fun answer(yes:Boolean){
  val prompt=phase as? Phase.Asking?:return
  if(!yes)return end(null)
  var launch=launchRequest?:return
  if(prompt.code!=GAME_WAITING)handOver?.invoke(prompt.fps)?.let{plain->
   launch=launchAction(launch.getString("game"),plain.playingDisplay,plain.options)
   launchRequest=launch;display=StreamSetup.SessionDisplay(plain.playingDisplay)
  }
  phase=Phase.Starting(prompt.title,prompt.game,if(prompt.code==GAME_WAITING)"Starting" else "Resuming")
  val from=if(prompt.gameId.isNotEmpty()&&prompt.deviceId.isNotEmpty())
   JSONObject().put("game",prompt.gameId).put("device",prompt.deviceId) else null
  send(launch.put("take_over",true).put("take_over_from",from))
 }
 /** Answers [Phase.LauncherNeeded]: [choice] is add or own_copy and launches again with it; null cancels. */
 fun answerLauncher(choice:String?){
  val prompt=phase as? Phase.LauncherNeeded?:return
  val launch=launchRequest
  if(choice==null||launch==null||(choice==LAUNCHER_OWN_COPY&&!prompt.launcher.ownCopy))return end(null)
  phase=Phase.Starting(prompt.title,prompt.game,"Starting")
  send(launch.put("launcher",choice))
 }
 internal open fun send(action:JSONObject){if(session?.command(action.toString())==false)end("Could not reach ${hostName.ifEmpty{"the host"}}. Try again.")}

 fun applyLive(values:JSONObject):Boolean {
  // Playing has a session; [liveCommand] says no without one.
  if(phase !is Phase.Playing||closing||reconnecting||display?.awaitingFormat==true)return false
  return live?.request(values,::liveCommand)==true
 }

 /** Whether this device's decoder plays the running stream at [width] x [height] and [fps]; open for tests, which have no decoder. */
 open fun supportsLiveMode(width:Int,height:Int,fps:Int):Boolean {
  val (maxWidth,maxHeight,maxFps)=display?.decoderLimits?:return false
  val video=facts?:return false
  return width<=maxWidth&&height<=maxHeight&&fps<=maxFps&&
   PlayingDisplay.canDecode(video.codec,video.hdr,width,height,fps)
 }

 internal fun control(json:String)=control(generation?:0L,json)
 /** A control reply of session [generation]; dropped unless it is the one that runs now. */
 internal fun sessionControl(generation:Long,json:String){if(generation==this.generation)control(generation,json)}
 /** Session [generation] failed. While a restart waits for the close, a failure proves nothing closed: no launch. */
 internal fun sessionError(generation:Long,message:String,reason:String?){
  if(generation!=this.generation)return
  if(restarting)finish(phase,"The game could not be closed") else end(connectionLost(host?.name?:hostName,reason),EndReason.toneFor(reason))
 }
 /** A seam for tests, which have no session: [generation] is the one that runs now, started on [host] with [playingDisplay]. */
 internal fun adopt(generation:Long,host:PairedHost?=this.host,playingDisplay:JSONObject?=null,game:Game?=null){
  this.generation=generation;this.host=host
  preparePadSlots()
  playingDisplay?.let{display=StreamSetup.SessionDisplay(it);live=liveFor(generation);note(game?.let{"${host?.id}/${it.id}"},game?.running==true)}
 }

 private fun preparePadSlots(){
  slots=PadSlots(firstPadSlot,phone=lane!=null){stableIdentity(it,"android-pad")}
  input.slots=slots
 }

 private var replied=false
 private var attached=false
 /** Why the connection ended: a reason the receiver detected names its cause and advice, a start that never finished names its step. */
 private fun connectionLost(host:String,reason:String?):String {
  // The table's words only: the transport's own text is never shown.
  // connection-ended has no line: the old words below, or the step a start failed at.
  if(reason!=EndReason.CONNECTION_ENDED)EndReason.adviceFor(reason)?.let{return it}
  if(phase !is Phase.Starting)return "The connection to $host was lost"
  val video=session?.telemetry()?.bitrateBitsPerSecond!=null
  return "The connection to $host was lost. ${ConnectStage.at(replied,!wantStream,attached,video).failure()}"
 }
 private fun control(generation:Long,json:String){
  replied=true
  val r=runCatching{JSONObject(json)}.getOrNull()?:return
  val arrival=if(r.optString("mygs_action")=="controllers")arrivals.removeFirstOrNull() else null
  if(arrival!=null){
   val (slot,generation)=arrival
   slots?.accepted(slot,generation,r)
  }else{
   var touchFirst=false
   handle(generation,r){
    if(firstPadSlot==0)reattachPads() else touchFirst=true
   }
   // Only while this session still runs: a reply that ended it has nothing left to tell.
   if(session!=null)replied(r)
   if(touchFirst)reattachPads()
  }
  // A reply means the native command queue had room to make progress.
  if(padArrivalBlocked&&sessionId!=null){
   padArrivalBlocked=false
   seatAttachedPads()
  }
 }
 /** Every control reply, after this player acted on it. */
 protected open fun replied(r:JSONObject){}
 /** Each input tick, before the state goes out. */
 protected open fun ticked(){}
 /** The session stopped (left, ended or closed). */
 protected open fun stopped(){}
 /** A new receiver session exists; it starts with input on and the sound up. */
 protected open fun sessionCreated(){}
 /** Whether closing the overlay may let input flow again; the phone's own gate decides there. */
 protected open fun inputGate()=true
 /** A command on the stream's connection; false with no session or a full queue. */
 fun command(json:String)=(session?.command(json)==true).also{if(it&&json.contains(CONTROLLERS))arrivals.addLast(null)}
 fun setInputEnabled(value:Boolean){session?.setInputEnabled(value)}
 /**
  * The window lost or regained focus without the app stopping (a system panel or prompt). Android sends no centring
  * stick event there, so what is held is let go and nothing goes out until focus returns.
  */
 fun windowFocus(has:Boolean){if(!active)return;if(!has){inputReset();input.clear()};session?.setInputEnabled(has&&!menu&&inputGate())}
 fun setMuted(value:Boolean){session?.setMuted(value)}
 /** The host's id for the attached stream, null until it is attached. */
 val streamSessionId get()=sessionId
 private fun handle(generation:Long,r:JSONObject,attachPads:()->Unit){
  val action=r.optString("mygs_action")
  if(restarting){
   // Only the host's ok to the close relaunches: a launch over a game still running would resume it.
   if(action=="close")return if(r.optBoolean("ok"))relaunchNow() else finish(phase,"The game could not be closed")
   // Another device took the game: back to the game page, nothing said.
   if(action=="connection_error"&&r.optString("code")=="continued")return finish(phase,null)
   if(action=="session_ended"||action=="connection_error")finish(phase,"The game could not be closed")
   return
  }
  if(action==LIVE_APPLY){
   val applied=live?.receive(generation,r).orEmpty()
   // A size or rate the running game took is saved by now: no restart is owed for it.
   if(applied.isNotEmpty())saved()?.let{s->restart?.applied(LIVE_RESTART_KEYS.filterKeys{it in applied}.values,restartValues(s))}
   if(applied.isNotEmpty()&&display?.expectFormat(applied)==true){
    ui.removeCallbacks(formatTimeout)
    ui.postDelayed(formatTimeout,FORMAT_WAIT_MS)
   }
   if(!menu&&!closing)applyStream()
   return
  }
  if(action=="resolution_status"){
   val st=ResolutionStatus.from(r)?:return
   resolution=st
   if(st.ask&&!askedResolution&&!watching&&st.game!=null){askedResolution=true;resolutionQuestion=st;closeMenu(ask=false)}
   return
  }
  if(action=="stream_format"){
   finishFormat(r)
   return
  }
  if(action=="input_v2"){
   input.inputV2Supported=r.optBoolean("supported")
   slots?.let{pads->
    val previous=pads.max
    pads.max=if(input.inputV2Supported)MAX_SLOTS else LEGACY_SLOTS
    if(pads.max>previous&&sessionId!=null)seatAttachedPads()
   }
   return
  }
  if(action=="text_input"){input.textSupported=r.optBoolean("supported");canType=input.textSupported&&input.allowed.keyboard;return}
  if(action=="microphone"){microphoneHost=r.optBoolean("supported");syncMicrophone();return}
  if(action=="live_codec"){liveCodec=r.optBoolean("supported");return}
  if(action=="host_metrics"){hostStats=if(r.optBoolean("ok"))r.optJSONObject("metrics")?.let(::hostStats) else null;return}
  if(action=="close"&&closing)return finish(phase,if(r.optBoolean("ok"))null else "The game could not be closed")
  // Another device took the game: back to the game page, nothing said.
  if(r.optString("code")=="continued"&&(action=="connection_error"||action=="session_ended"))return finish(phase,null)
  if(action=="session_ended"||action=="connection_error"){
   // The cause as it arrived: the screen shows advice, which names no cause.
   android.util.Log.i("MygsPlayback","stream_end_cause action=$action end_reason=${r.optString("end_reason").ifEmpty{"-"}} code=${r.optString("code").ifEmpty{"-"}} message=${r.optString("message")}")
   val reason=r.optString("end_reason").ifEmpty{null}
   // Words from the codes only; the host's message stays in the log line above.
   return end(connectionLost(host?.name?:hostName,reason),EndReason.toneFor(reason))
  }
  if(!r.optBoolean("ok",true)&&(action=="launch"||action=="resume")){
   val starting=phase as? Phase.Starting
   if(starting!=null&&launchRequest!=null){
    if(action=="launch"&&r.optString("message")=="own-session-running"){
     stage("Resuming")
     send(JSONObject().put("type","resume"))
     return
    }
    val error=r.optJSONObject("error")
    val code=error?.optString("code")
    if(error!=null&&(code==GAME_WAITING||code==GAME_ON_OTHER_SCREEN)){
     // A host that heard of its own game late names neither the game nor itself.
     phase=Phase.Asking(starting.title,starting.game,error.getString("code"),error.optString("game").ifEmpty{starting.game.name},error.optString("device").ifEmpty{hostName.ifEmpty{"the host"}},error.optString("game_id"),error.optString("device_id"),r.optBoolean("viewers")&&error.optBoolean("watchable"),r.optInt("running_fps").takeIf{it>0},error.optBoolean("joinable"))
     // The same game on another screen: Play here moves it without asking.
     if(code==GAME_ON_OTHER_SCREEN)answer(true)
     return
    }
    launcherNeeded(error)?.takeIf{action=="launch"}?.let{
     phase=Phase.LauncherNeeded(starting.title,starting.game,it)
     return
    }
   }
  }
  // A refused picture mode is forgotten, so the next start asks with the current Settings.
  if(!r.optBoolean("ok",true)&&action in setOf("launch","resume","stream","watch")){if(!reconnecting)displayOf=null
   // A refusal this device may answer goes to the game page as a question; its line stays on the Play row.
   val question=if(action=="launch")launchQuestion(r.optJSONObject("error")) else null
   return if(question!=null)finish(phase,question.title,question=question) else finish(phase,hostMessage(r)?:"The game could not start",code=r.optJSONObject("error")?.optString("code")?.ifEmpty{null})
  }
  if(action=="launch_progress"){
   val starting=phase as? Phase.Starting?:return
   val steps=(starting.steps?:LaunchSteps()).next(r.optString("phase"),r.optString("stage"),r.optJSONArray("stages")?.let{a->List(a.length()){a.optString(it)}},r.optString("note"),
    r.optDouble("progress").takeIf{r.has("progress")&&it.isFinite()})
   phase=starting.copy(stage=steps.text,steps=steps)
   return
  }
  when(r.optString("media_state")){
   "starting"->stage("Waiting for the picture")
   "failed"->return end(hostMessage(r)?:"The host could not stream the game")
   "streaming"->{
    (phase as? Phase.Starting)?.let{phase=Phase.Playing(it.title,it.game);playingSince=SystemClock.elapsedRealtime()}
    if(reconnecting)reconnected()
    // A change chosen while the stream was attaching (the first attach or a reconnect) is applied now.
    if(!menu&&!closing)applyStream()
   }
  }
  if(action=="watch"&&r.optBoolean("ok")){attached=true;watchSession=r.optString("session_id").ifEmpty{null}}
  // The lead left and the host promoted this joined screen: its input plays and it may close the game.
  if(action=="screen_role"&&r.optString("role")=="lead"&&watching){
   val id=watchSession?:return
   watching=false;sessionId=id
   haptics.begin(id)
   attachPads()
   return
  }
  if(action=="stream"&&r.optBoolean("ok")&&!r.isNull("session_id")){
   sessionId=r.getString("session_id");attached=true
   haptics.begin(sessionId!!)
   attachPads()
  }
  if((action=="stream"&&!r.isNull("session_id")||action=="watch")&&r.optBoolean("ok")){
   val v=r.optJSONObject("video")
   display?.facts=v?.let{StreamFacts(it.optString("codec","h264"),it.optInt("width"),it.optInt("height"),it.optInt("fps"),it.optBoolean("hdr"),it.optInt("bitrate_kbps").takeIf{k->k>0},it.optInt("fps_millis").takeIf{m->m>0})}
   facts?.let{live?.seedPicture(it)}
   // What Automatic chose: Settings' Video codec names it ("Auto (HEVC)").
   if(!watching)saved()?.takeIf{it.codec=="auto"}?.let{s->facts?.codec?.let(s::noteCodec)}
   val caps=r.optJSONObject("input_capabilities")
   input.relativeMouseSupported=caps?.optBoolean("relative_mouse",false)==true
   input.allowed=Allowed.from(caps);canType=input.textSupported&&input.allowed.keyboard
   stage("Waiting for the picture")
  }
  if(wantStream&&r.optBoolean("ok")&&!r.isNull("running")){
   wantStream=false
   launchRequest=null
   stage("Connecting")
   attachStream()
  }
 }
 private fun stage(text:String){(phase as? Phase.Starting)?.let{phase=it.copy(stage=text,steps=null)}}
 private fun hostMessage(r:JSONObject)=hostWords(r.optString("message"),hostName.ifEmpty{"The host"},r.optJSONObject("error")).takeIf{it.isNotBlank()}

 /** The phone can also play the rumble of its selected physical pad while touch controls are hidden. */
 protected open val phoneRumbleDevice:Int? get()=null

 private fun feedback(json:String){
  runCatching{
   val f=JSONObject(json);val age=f.optLong("_mygs_queue_age_ms",0).coerceIn(0,60000)
   if(f.has("pad_mouse"))padMouse=f.getBoolean("pad_mouse")
   val slot=f.optInt("slot",0)
   if(f.has("controller_generation")){
    val generation=f.getLong("controller_generation")
    val current=lane?.let{it.slot==slot&&it.live&&it.generation==generation}==true
     || slots?.acceptsFeedback(slot,generation)==true
    if(!current)return
   }
   if(f.optString("kind")=="rumble"){
    val mirror=phoneRumbleDevice?.let{slots?.playingSlot(it)}==slot
    haptics.rumble(f.getInt("strong"),f.getInt("weak"),f.getLong("duration_ms"),haptics.generation,SystemClock.elapsedRealtime()-age,slot,mirror)
   }
   else haptics.feedback(f,haptics.generation,SystemClock.elapsedRealtime()-age)
  }.onFailure{haptics.cancel()}
 }

 private var inputSentAt=0L
 /** The whole state every 20 ms, at once when a button changes, and when a stick or trigger moves (at most every 4 ms). */
 private val inputTick=object:Runnable{override fun run(){
  ui.removeCallbacks(this)
  val s=session?:return
  inputSentAt=SystemClock.uptimeMillis()
  ticked()
  sessionId?.let{if(!menu)s.input(JSONObject().put("type","input").put("session_id",it).put("state",input.snapshot(lane)).toString())}
  ui.postDelayed(this,20)
 }}
 fun inputChanged(now:Boolean=false){
  val wait=if(now)0 else 4-(SystemClock.uptimeMillis()-inputSentAt)
  if(wait<=0)inputTick.run() else {ui.removeCallbacks(inputTick);ui.postDelayed(inputTick,wait)}
 }

 /** A null Surface is detached before it is released, also from a session that is still closing. */
 fun setSurface(value:Surface?){surface=value;runCatching{(session?:if(value==null)retiring else null)?.setSurface(value)}}

 /** The overlay opened or closed, or the session stopped: the app's key rules start over. */
 protected open fun inputReset(){}
 /** Closes the overlay and opens the soft keyboard; what it commits is typed on the host. */
 fun openKeyboard(){if(!canType)return;closeThen{keyboardAsked++}}
 /** Types [text] on the host as keys, at most one packet's worth ([InputCapture.TEXT_WINDOW] characters). */
 fun type(text:String){
  if(!canType||text.isEmpty())return
  input.typeText(text.substring(0,text.offsetByCodePoints(0,minOf(text.codePointCount(0,text.length),InputCapture.TEXT_WINDOW))))
  inputChanged(now=true)
 }
 /** The overlay's Paste as typing: closes it, then types the clipboard's text. */
 fun pasteAsTyping(text:String){if(!canType)return;closeThen{type(text)}}
 /** What runs once the overlay closed, after the restart prompt if one is due; a close of the game drops it. */
 private var afterClose:(()->Unit)?=null
 protected fun closeThen(then:()->Unit){if(!menu)return then();afterClose=then;closeMenu()}
 fun openMenu(){if(!active||phase is Phase.Asking||phase is Phase.LauncherNeeded||resolutionQuestion!=null||menu)return;menu=true;typing=false;inputReset();input.clear();session?.setInputEnabled(false)}
 /** Closes the overlay. With [ask], restart-class changes may keep it open for the prompt ([restartAsk]); the next close asks again. */
 fun closeMenu(ask:Boolean=true){
  if(!menu)return
  if(ask&&!closing&&restartAsk?.invoke()==true)return
  menu=false;inputReset();input.clear();session?.setInputEnabled(inputGate());if(!closing)applyStream()
  val then=afterClose;afterClose=null;if(!closing)then?.invoke()
 }
 /**
  * What the overlay changed that an attach decides: the stream attaches again on the same connection (the host ends
  * the old attachment and starts one with the new choices) while the game keeps running. That covers the bitrate,
  * the audio codec, error correction and the delivery choices, and with the same reattach this device's own
  * playback (Latency, audio effects: [rebuildPlayback]).
  */
 private fun applyStream(){
  // A viewer takes the screen's stream as it is.
  if(watching)return
  val current=display?:return
  val desired=wanted()
  val bitrate=StreamSetup.bitrateMbps(desired)
  val changedBitrate=bitrate!=wantedBitrate
  val next=StreamSetup.forResume(current.request,if(changedBitrate)desired else StreamSetup.withBitrate(desired,StreamSetup.bitrateMbps(current.request)))
  val choices=saved()?.let(StreamSetup.Playback::of)
  val rebuild=choices!=null&&playback!=null&&choices!=playback
  val also=rebuild||!StreamSetup.sameDelivery(attachedWith,desired)
  if(!StreamSetup.needsReattach(current.request,next,reconnecting,current.awaitingFormat||live?.pending()==true,also))return
  if(phase is Phase.Playing){
   wantedBitrate=bitrate;attachedWith=desired
   current.request=next;reconnecting=true;ui.postDelayed(reconnectTimeout,RECONNECT_WAIT_MS)
   if(choices!=null&&rebuild){playback=choices;rebuildPlayback(choices)}
   attachStream(changedBitrate)
  }
  // Not attached yet: the stream about to be asked for uses it. Playback waits for the picture.
  else if(wantStream){wantedBitrate=bitrate;attachedWith=desired;current.request=next}
 }
 /**
  * This device's playback is built again on the same Surface with [choices], as the reattach starts: the new
  * attachment begins on a key frame. Audio effects follow [app.mygs.receiver.AudioEffects.context], which the play
  * screen keeps to the saved switch.
  */
 internal open fun rebuildPlayback(choices:StreamSetup.Playback){
  session?.rebuildPlayback(LatencyProfile.parse(choices.latency))
 }
 private fun attachStream(sessionBitrate:Boolean=false){
  val request=JSONObject().put("type","stream").put("playing_display",display?.request)
  if(sessionBitrate)request.put("session_bitrate",true)
  send(request)
 }
 private fun finishFormat(reply:JSONObject?=null){
  display?.finishFormat(reply)
  ui.removeCallbacks(formatTimeout)
  if(!menu&&!closing)applyStream()
 }
 /** The host already committed the mode. A missed event must not hold up the next edit or attach. */
 private val formatTimeout=Runnable{finishFormat()}
 private fun reconnected(){reconnecting=false;ui.removeCallbacks(reconnectTimeout)}
 /** The host's word that the picture is back was missed: stop saying Reconnecting; a lost stream ends on its own. */
 private val reconnectTimeout=Runnable{reconnecting=false}

 /**
  * Set by the app: closes the game on a host and shows it as closed at once (the game page's Close game), over the
  * session that plays it ([CloseWay]) while that still stands. [closeFailed] hears why, when the host could not.
  */
 var closeOnHost:((hostId:String,live:CloseWay?)->Unit)?=null
 /** The host could not close the game [closeGame] left: its game page says [why]. */
 fun closeFailed(why:String){(phase as? Phase.Ended)?.let{phase=it.copy(message=why,tone=EndTone.ERROR)}}
 /** The question's answer, sent to the host, which keeps it: Yes follows the game ([FOLLOW_GAME]), No keeps the size ([KEEP_SIZE]). */
 fun answerResolution(yes:Boolean){
  resolutionQuestion?:return
  resolutionQuestion=null
  live?.request(JSONObject().put(RESOLUTION_KEY,if(yes)FOLLOW_GAME else KEEP_SIZE),::liveCommand)
 }
 /** A session's live changes; the values the host saved become the playing game's own here too. */
 private fun liveFor(generation:Long)=LiveOverlaySettings(generation).also{l->l.save={saved()?.saveLive(it)}}
 /** Sends a live settings command; a seam for tests, which have no session. */
 internal open fun liveCommand(json:String)=command(json)
 /** Close the game on the host. */
 fun closeGame(){
  // A viewer cannot close the other device's game: it leaves.
  if(watching)return leave()
  if(closing)return
  // The stream ends here and now, shown as closed; its connection stays until the host has the close, which takes the game
  // down however long that takes. Leaving first would tell the host to keep the game, and a second connection can be lost.
  val playing=phase as? Phase.Playing;val on=host;val close=closeOnHost
  if(playing!=null&&on!=null&&close!=null){
   finish(playing.copy(game=playing.game.copy(running=false)),null){live->close(on.id,live)}
   return
  }
  closing=true;closeMenu();send(JSONObject().put("type","close"))
  // The host answers once the game is down; give up waiting after a while.
  ui.postDelayed(closeTimeout,CLOSE_WAIT_MS)
 }
 /**
  * Restart the game: close it on the host, wait for the close, then launch the same game on the same host with the
  * saved values ([relaunch]) through [start], with its stages and its failure screen. The new start has a new
  * session, so nothing the old one still sends can reach it. Only while [canRestart].
  */
 fun restartGame(){
  val playing=phase as? Phase.Playing?:return
  if(!canRestart||closing)return
  closing=true;restarting=true;closeMenu()
  phase=Phase.Starting(playing.title,playing.game.copy(running=false),"Restarting")
  send(JSONObject().put("type","close"))
  ui.postDelayed(closeTimeout,CLOSE_WAIT_MS)
 }
 /** The old game is down: the old session goes, then the normal start. */
 private fun relaunchNow(){
  val starting=phase as? Phase.Starting?:return
  val to=host;val plan=relaunch?.invoke()
  stopSession()
  if(to==null||plan==null)return finish(starting,"The game could not start")
  begin(to,starting.title,starting.game,plan)
 }
 /** The start after a restart; a seam for tests, which have no host to connect to. */
 internal open fun begin(host:PairedHost,title:Title,game:Game,plan:Relaunch)=start(host,title,game,plan.playingDisplay,plan.options,plan.latency,matrix)
 private var closing=false
 /** [restartGame] waits for the game to close. */
 private var restarting=false
 /** The host did not answer the close. A restart does not launch over a game that may still run. */
 internal fun closeTimedOut(){if(closing)finish(phase,if(restarting)"The game could not be closed" else null)}
 private val closeTimeout=Runnable{closeTimedOut()}
 /** Leave the stream; the host keeps the game for its grace period, so Resume picks it up. */
 fun leave(message:String?=null){finish(phase,message)}
 private fun end(message:String?,tone:EndTone=EndTone.ERROR){finish(phase,message,tone=tone)}
 private fun finish(p:Phase,message:String?,continued:Boolean=false,question:LaunchQuestion?=null,tone:EndTone=if(message==null)EndTone.NEUTRAL else EndTone.ERROR,code:String?=null,close:((CloseWay?)->Unit)?=null){
  val (title,game)=when(p){is Phase.Starting->p.title to p.game;is Phase.Asking->p.title to p.game;is Phase.LauncherNeeded->p.title to p.game;is Phase.Playing->p.title to p.game;is Phase.Ended->p.title to p.game;Phase.Idle->return}
  // Stream Matrix reads this log line. Take the counters before the session closes.
  val summary=session?.takeIf{p is Phase.Playing}?.let{s->runCatching{streamSummary(s.telemetry(),s.streamStats()?.network,s.drops.totals())}.getOrNull()}
  summary?.let{android.util.Log.i("MygsPlayback","stream_summary $it")}
  android.util.Log.i("MygsPlayback","stream_end shown=${message?:"-"} continued=$continued tone=$tone")
  stopSession(close)
  phase=Phase.Ended(title,game,message,continued,question,tone,code)
 }
 fun acknowledge(){if(phase is Phase.Ended)phase=Phase.Idle}
 /** Cancel on the launch question: it closes, nothing is launched, and its line stays on the game page. */
 fun dismissQuestion(){(phase as? Phase.Ended)?.let{phase=it.copy(question=null)}}

 /** Lets the session go; with [close] it is handed over to be ended with a close of the game. */
 private fun stopSession(close:((CloseWay?)->Unit)?=null){
  microphoneHost=false;microphone.stop()
  ui.removeCallbacks(inputTick);ui.removeCallbacks(closeTimeout);ui.removeCallbacks(reconnectTimeout);ui.removeCallbacks(formatTimeout);menu=false;typing=false;closing=false;restarting=false;generation=null;inputReset();resolution=null;resolutionQuestion=null;askedResolution=false
  display?.let{it.finishFormat();it.facts=null}
  padSensors.close();input.clear();input.slots=null;slots?.clear();slots=null;arrivals.clear();padArrivalBlocked=false;input.allowed=Allowed();input.relativeMouseSupported=false;input.textSupported=false;input.inputV2Supported=false;watching=false;joined=false;watchSession=null;canType=false;haptics.stop();sessionId=null;wantStream=false;launchRequest=null;live=null;perf=null;hostStats=null;liveCodec=false;last=null;reconnecting=false;playingSince=0
  stopped()
  if(close!=null)return close(session?.let{s->session=null;retiring=s
   {received->try{runCatching{s.setSurface(null)};s.closeGame(received)}finally{if(retiring===s)retiring=null}}
  })
  session?.let{s->session=null;retiring=s;Thread{runCatching{s.setSurface(null)};runCatching{s.close()};if(retiring===s)retiring=null}.start()}
 }

 private var last:ReceiverTelemetry?=null;private var lastAt=0L
 /**
  * Called once a second while the performance bar or the overlay shows; reads counters the
  * receiver already keeps, and asks the host for its figures on the stream's own connection
  * (the native side keeps one such request in flight). Not while a reconnect or a close waits
  * in the command queue: a queue filled by these must never refuse that command. [host] false reads the receiver's
  * counters only (the phone's connection chip samples while nothing shows the host's figures).
  */
 fun streamStats()=session?.streamStats()
 /** When this stream's picture began (elapsed realtime), 0 before. */
 private var playingSince=0L
 /**
  * The overlay's Info facts now ([infoFacts]), from what this player already holds; refreshed with each [sample].
  * [link] is this device's network as the app reads it ("Wi-Fi", "Wired").
  */
 fun info(link:String?=null):List<PerfItem> {
  // The path asked for, or QUIC once the host's UDP port proved blocked.
  val transport=if(perf?.udpBlocked==true)"QUIC" else display?.request?.optString("video_transport")?.takeIf{it.isNotEmpty()}?.let{if(it=="quic")"QUIC" else "UDP"}
  val now=SystemClock.elapsedRealtime()
  val pads=slots?.playing().orEmpty()
  return infoFacts(hostName,link,transport,facts,perf,hostStats,session?.telemetry()?.freezes,(now-playingSince).takeIf{playingSince>0},
   pads.mapNotNull{input.batteries?.of(it,now)?.optInt("percent",-1)?.takeIf{p->p>=0}})
 }

 fun sample(host:Boolean=true){
  val s=session?:return
  if(host&&!reconnecting&&!closing)s.command(METRICS)
  val t=s.telemetry()
  val now=SystemClock.elapsedRealtime()
  val net=s.streamStats()?.network
  fun num(k:String)=net?.optDouble(k)?.takeIf{it.isFinite()}
  perf=perfSample(last,t,now-lastAt).copy(captureMs=num("capture_ms"),hostMs=num("host_ms"),rttMs=num("rtt_ms"),udpBlocked=net?.optBoolean("udp_blocked")==true)
  last=t;lastAt=now
 }

 /** Motion and rumble follow the pad's own slot. */
 fun pick(next:InputDevice?){
  if(next!=null&&seat(next))padSensors.attach(next)
 }
 /** An unplugged controller lets go of everything it held; the others play on. */
 open fun deviceRemoved(id:Int){
  padSensors.detach(id);input.deviceRemoved(id);unseat(id)
  if(phase is Phase.Playing&&!menu)inputChanged(now=true)
 }
 /** The Xbox USB driver is TV-only. Its pads have their own slots without an Android InputDevice. */
 private val driverPads=linkedMapOf<Int,Pair<String,HapticActuator>>()
 fun driverPadOpened(id:Int,key:String,motors:HapticActuator){
  driverPads[id]=key to motors
  seatDriverPad(id)
 }
 fun driverPadGone(id:Int){driverPads.remove(id);deviceRemoved(id)}
 protected fun seatDriverPad(id:Int):Boolean {
  val (key,motors)=driverPads[id]?:return false
  return seat(id,key,{ControllerType.XBOX},{Capabilities(false,false,motors.available)}){motors}
 }
 protected fun requeuePhysicalPads(released:Int?){
  released?.let{haptics.slotController(it,null)}
  seatAttachedPads()
 }
 private fun reattachPads(){
  slots?.reattached()
  seatAttachedPads()
 }
 private fun seatAttachedPads(except:Int?=null){
  if(slots==null)return
  InputDevice.getDeviceIds()?.forEach{if(it!=except)seat(InputDevice.getDevice(it))}
  driverPads.keys.forEach{if(it!=except)seatDriverPad(it)}
 }
 fun close(){stopSession();phase=Phase.Idle}
 /**
  * [device] takes its own slot and, once the stream is attached, arrives in it (one request per visit,
  * its rumble then goes to it alone). True when it plays in that slot.
  */
 protected fun seat(device:InputDevice?):Boolean {
  if(slots==null||device==null||device.id<0||!isStreamPad(device))return false
  return seat(device.id,device.descriptor,{controllerTypeOf(device.vendorId,device.productId)},{capabilitiesOf(device)}){padHaptics(device)}
 }
 private inline fun seat(id:Int,key:String,type:()->ControllerType,caps:()->Capabilities,motors:()->HapticActuator?):Boolean {
  val p=slots?:return false
  val pad=p.assign(id,key)?:return false
  padAssigned()
  if(sessionId!=null&&p.ask(pad)){
   if(queuePadArrival(pad.arrive(type(),caps()).toString())){
    arrivals.addLast(pad.slot to pad.generation)
    haptics.slotController(pad.slot,motors())
   }else{
    p.unask(pad)
    padArrivalBlocked=true
   }
  }
  return true
 }
 internal open fun queuePadArrival(json:String)=session?.command(json)==true
 private fun unseat(id:Int){
  val slot=slots?.gone(id)?:return
  haptics.slotController(slot,null)
  if(sessionId!=null)seatAttachedPads(except=id)
 }
 private companion object {
  /** The host's keys of a live change and the restart value each one settles ([restartValues]). */
  val LIVE_RESTART_KEYS=mapOf("display.resolution" to "picture:resolution","display.fps" to "picture:fps")
  const val CLOSE_WAIT_MS=10_000L;const val RECONNECT_WAIT_MS=10_000L;const val FORMAT_WAIT_MS=2_000L;const val METRICS="""{"type":"host_metrics"}""";const val CONTROLLERS="\"type\":\"controllers\"" }
}
