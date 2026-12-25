package app.mygs.receiver

import android.view.Surface
import org.json.JSONArray
import org.json.JSONObject
import java.util.concurrent.Executor
import java.util.concurrent.atomic.AtomicLong

/** An input state with nothing held; with [lane] and [slots], their seated slots are released too. */
fun neutralState(lane:ControllerLane?,slots:PadSlots?=null):JSONObject {
 val state=JSONObject("""{"controller":{"buttons":0,"left_stick":[0,0],"right_stick":[0,0],"triggers":[0,0],"dpad":[0,0],"gyro":null,"acceleration":null,"touchpad":[]},"keyboard_keys":[],"mouse_delta":[0,0],"mouse_scroll":[0,0],"mouse_buttons":0,"touches":[]}""")
 lane?.let{state.put("controllers",it.controllers(JSONObject(state.getJSONObject("controller").toString())))}
 slots?.let{p->val all=state.optJSONArray("controllers")?:JSONArray();val more=p.states{JSONObject(state.getJSONObject("controller").toString())};for(i in 0 until more.length())all.put(more.get(i));state.put("controllers",all)}
 return state
}

internal interface ReceiverTransport {
 fun open(address:String,certificate:ByteArray):Long
 fun command(handle:Long,action:String):Boolean
 val waitsForEvents:Boolean get()=false
 /** A video unit that fits [video] is written there and [videoHeader] (tag, big-endian length) is returned. */
 fun poll(handle:Long,pcm:ByteArray,timedPcm:ByteArray,video:java.nio.ByteBuffer?,videoHeader:ByteArray,wait:Boolean):ByteArray?
 /** While [attached], audio goes only to [pollAudio] and [poll] skips it; false when the transport cannot split it off. */
 fun audioLane(handle:Long,attached:Boolean)=false
 /** The next audio event (tag 2 or 3) in a fresh array, waiting at most [waitMs]; [queuedNs] is the output's unplayed audio, -1 unknown. */
 fun pollAudio(handle:Long,waitMs:Long,queuedNs:Long):ByteArray?=null
 fun wake(handle:Long){}
 fun stats(handle:Long):String?=null
 fun microphone(handle:Long,pcm:ShortArray){}
 fun clearFeedback(handle:Long)
 /** [Native.closeGame] and [Native.closeAnswer]; both block. */
 fun closeGame(handle:Long)=false
 fun closeAnswer(handle:Long):String?=null
 fun close(handle:Long)
}
private object NativeReceiverTransport:ReceiverTransport {
 override fun open(address:String,certificate:ByteArray)=Native.open(address,certificate)
 override fun command(handle:Long,action:String)=Native.command(handle,action)
 override val waitsForEvents=true
 override fun poll(handle:Long,pcm:ByteArray,timedPcm:ByteArray,video:java.nio.ByteBuffer?,videoHeader:ByteArray,wait:Boolean)=Native.poll(handle,pcm,timedPcm,video,videoHeader,wait)
 override fun audioLane(handle:Long,attached:Boolean)=Native.audioLane(handle,attached)
 override fun pollAudio(handle:Long,waitMs:Long,queuedNs:Long)=Native.pollAudio(handle,waitMs,queuedNs)
 override fun wake(handle:Long)=Native.wake(handle)
 override fun stats(handle:Long)=Native.stats(handle)
 override fun microphone(handle:Long,pcm:ShortArray)=Native.microphone(handle,pcm)
 override fun clearFeedback(handle:Long)=Native.clearFeedback(handle)
 override fun closeGame(handle:Long)=Native.closeGame(handle)
 override fun closeAnswer(handle:Long)=Native.closeAnswer(handle)
 override fun close(handle:Long)=Native.close(handle)
}
internal interface ReceiverPlayback:AutoCloseable {
 fun configureClock(isCommon:Boolean)
 fun configureVideo(video:VideoStream)
 /** The sound the stream reply negotiated; stereo PCM until then. */
 fun configureAudio(audio:AudioStream){}
 fun setMuted(value:Boolean)
 fun video(packet:ByteArray)
 /** A reusable direct buffer the transport may fill with the next access unit; null keeps the array path. */
 fun inputBuffer():java.nio.ByteBuffer?=null
 /** An access unit written into [inputBuffer], from position 0 to its limit. */
 fun video(unit:java.nio.ByteBuffer){val packet=ByteArray(unit.limit());unit.duplicate().apply{position(0)}.get(packet);video(packet)}
 fun videoDiscontinuity(metrics:String)
 fun audio(packet:ByteArray)
 fun audioTimed(packet:ByteArray)
 /** A borrowed packet is valid only until the next transport poll. */
 fun audioBorrowed(packet:ByteArray,timed:Boolean){
  if(timed)audioTimed(packet.copyOf())else audio(packet.copyOf())
 }
 /** Takes audio from [source] on the playback's own audio thread; false keeps it arriving through [audio]. */
 fun takeAudio(source:(Long,Long)->ByteArray?)=false
 /** Waits up to waitUs for decoder output when it can; false means the caller idles instead. */
 fun drain(waitUs:Long):Boolean
 fun telemetry():ReceiverTelemetry
 /** Decoder and presentation drops since the last call. */
 fun takeDrops():List<DropEvent> =emptyList()
 /** True once after the decoder was flushed or rebuilt by its recovery: the host is asked for a key frame. */
 fun takeKeyframeRequest()=false
 /** True once after a decoder the quirks table flags for the H.264 SPS fix-up was configured. */
 fun takeSpsPatch()=false
 /** True once after the decoder gave up on its codec: the host is asked to step down to another one. */
 fun takeCodecFallback()=false
 /** The host could not step down: end the stream as a decoder failure did before. */
 fun codecFallbackRefused():Unit=throw StreamEnded(StreamEnded.DECODER_FAILED,"Decoder failed")
 /** The decoder recovery still has a step to try: no picture yet is not a stall. */
 fun recovering()=false
 /** The last reading before close: teardown time is not a freeze. */
 fun finalTelemetry():ReceiverTelemetry=telemetry()
 /** A codec call hung and the stream ended from another thread; called there. A later [close] does not count the stream as healthy. */
 fun hung(){}
 /** [mark] is called as each slow codec step starts (a decoder tried, a configure, a reset, a release): each gets its own time limit. */
 fun watchCodec(mark:()->Unit){}
}

/**
 * The receiver ended the stream for a reason it detected; [reason] is the Rust `CloseReason` code (kebab-case) the
 * app's advice table is keyed by.
 */
open class StreamEnded(val reason:String,message:String):IllegalStateException(message){
 companion object{const val DECODER_FAILED="decoder-failed";const val DECODER_HUNG="decoder-hung"}
}

/** The watchdog ended the stream; the message is [Stall.words] so the listener can name the cause. */
class StreamStalled(val stall:Stall):StreamEnded(stall.reason,stall.words)

/** What became of a close: whether the host has it, and its [reply] once the game was down; null when none came in time. */
class CloseAnswer(val received:Boolean,val reply:String?=null)

/** Owns one control/media poll worker, a surface-scoped decoder, and cancellable feature calls.
 * It connects/polls immediately, including enrollment and library control with no Surface.
 * Surface instances remain caller-owned; detach before releasing one. Callbacks are generation
 * tagged and delivered through the supplied executor. A callback may close its own session.
 * Close/replacement fence callbacks at dispatch admission; an admitted application callback
 * may finish afterward. Application code never runs under the worker lifecycle monitor. */
class MygsReceiverSession internal constructor(
 address:String,certificate:ByteArray,
 listener:Listener?,executor:Executor,markerProbe:Boolean,
 private val transport:ReceiverTransport,
 private val playbackFactory:(Surface)->ReceiverPlayback,
 featureClient:MygsFeatureClient?,
 private val matrixDiagnostics:Boolean=false,
 /** The Latency choice [playbackFactory] reads when it builds a playback; [rebuildPlayback] changes it. */
 private val latency:java.util.concurrent.atomic.AtomicReference<LatencyProfile>?=null
):AutoCloseable {
 interface Listener {
  fun onControl(generation:Long,json:String)
  fun onFeedback(generation:Long,json:String)
  fun onError(generation:Long,message:String)
  /** [onError] with the client-detected end reason ([StreamEnded.reason]), null for any other failure. */
  fun onError(generation:Long,message:String,reason:String?)=onError(generation,message)
 }
 @JvmOverloads constructor(address:String,certificate:ByteArray,listener:Listener?=null,executor:Executor=Executor{it.run()},markerProbe:Boolean=false,latencyProfile:LatencyProfile=LatencyProfile.BALANCED,matrixDiagnostics:Boolean=false):
  this(address,certificate,listener,executor,markerProbe,java.util.concurrent.atomic.AtomicReference(latencyProfile),matrixDiagnostics)
 private constructor(address:String,certificate:ByteArray,listener:Listener?,executor:Executor,markerProbe:Boolean,latency:java.util.concurrent.atomic.AtomicReference<LatencyProfile>,matrixDiagnostics:Boolean):
  this(address,certificate,listener,executor,markerProbe,NativeReceiverTransport,{Playback(it,markerProbe,latency.get())},MygsFeatureClient(address,certificate),matrixDiagnostics,latency)
 val generation:Long=nextGeneration.incrementAndGet()
 private val lock=java.lang.Object()
 private var closed=false
 private var ended=false
 /** [closeGame] still needs the connection: the worker's end does not close it. */
 @Volatile private var closingGame=false
 private val nativeClosed=java.util.concurrent.atomic.AtomicBoolean()
 private var inputEnabled=true
 private var muted=false
 private var target:Surface?=null
 private var surfaceVersion=0L
 private var appliedSurfaceVersion=0L
 private var listener=listener
 private var executor=executor
 private var callbackVersion=0L
 private var feedbackVersion=0L
 private val features=featureClient
 private val handle=transport.open(address,certificate.copyOf())
 @Volatile var sessionId:String?=null;private set
 /** The controller lane the input packets use, if any: the neutral packet releases its slots too. */
 @Volatile var lane:ControllerLane?=null
 /** Separately seated pads ([InputCapture.slots]): the neutral packet releases them too. */
 @Volatile var slots:PadSlots?=null
 @Volatile private var snapshot=emptyTelemetry()
 /** Every video frame this session lost, with its cause. */
 val drops=DropLog()
 /** The worker's calls into the player, where every codec call is made: one that never returns ends the stream. */
 private val codecWatch=CodecCallWatch()
 /** The worker's player, for the watcher to tell it hung. */
 @Volatile private var watched:ReceiverPlayback?=null
 /** The watcher ended the stream: the stuck worker is not waited for. */
 @Volatile private var hungEnd=false
 private var replaceOnWorker:(()->Unit)?=null
 private var retireOnWorker:(()->Unit)?=null
 private val worker=Thread({
  // One thread receives and drains the decoder; the player's own thread takes and writes audio. A refusal is logged and ignored.
  runCatching{android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_URGENT_DISPLAY)}.onFailure{android.util.Log.w("MygsPlayback","Receiver thread priority refused: ${it.message}")}
  runWorker()
 },"mygs-receiver-$generation")
 // Before the worker starts: its end cancels the check.
 private val hangCheck=hangWatcher.scheduleWithFixedDelay({checkHang()},CodecCallWatch.CHECK_MS,CodecCallWatch.CHECK_MS,java.util.concurrent.TimeUnit.MILLISECONDS)
 // Above the UI's default so a busy launcher thread cannot hold a decoded frame back.
 init{
  if(matrixDiagnostics)transport.command(handle,"""{"type":"matrix_diagnostics"}""")
  worker.priority=Thread.NORM_PRIORITY+2;worker.start()
 }
 private inline fun <T> codec(block:()->T):T {codecWatch.enter(System.nanoTime());try{return block()}finally{codecWatch.exit()}}
 /** On the watcher thread: the worker is stuck in a codec call, so the stream ends from here, once. Its later output is dropped. */
 private fun checkHang(){
  if(!codecWatch.hung(System.nanoTime()))return
  val version:Long;val destination:Executor
  synchronized(lock){if(closed||ended)return;ended=true;hungEnd=true;sessionId=null;callbackVersion++;version=callbackVersion;destination=executor;lock.notifyAll()}
  hangCheck.cancel(false)
  // Not decoder_failed to the host: it would step this attachment's encoder down while the stream ends, and a new attachment negotiates again.
  runCatching{watched?.hung()}
  android.util.Log.w("MygsPlayback","Decoder call did not return for ${CodecCallWatch.LIMIT_S} s: ending the stream")
  closeNative()
  dispatch(version,destination,null){it.onError(generation,HUNG_WORDS,StreamEnded.DECODER_HUNG)}
 }

 fun setListener(listener:Listener?,executor:Executor){synchronized(lock){if(!closed){callbackVersion++;this.listener=listener;this.executor=executor}}}
 fun command(action:String):Boolean {
  if(!fits(action))return false
  val type=try{JSONObject(action).optString("type")}catch(_:Exception){return false}
  return send(action,type)
 }
 /** A `type: input` command, sent without parsing it again for its type: it goes from the UI thread up to 250 times a second. */
 fun input(action:String):Boolean=fits(action)&&send(action,"input")
 private fun send(action:String,type:String):Boolean=synchronized(lock){
  if(closed||ended)return false
  if(type=="input"&&!inputEnabled)return false
  if(type=="close"||type=="disconnect"){feedbackVersion++;neutralize();transport.clearFeedback(handle)}
  transport.command(handle,action)
 }
 /** One microphone frame ([MicrophoneCapture]); dropped once the session closed or ended. */
 fun microphone(pcm:ShortArray){synchronized(lock){if(!closed&&!ended)transport.microphone(handle,pcm)}}
 fun feature(request:String):FeatureResponse {
  synchronized(lock){check(!closed&&!ended){"Session is closed"}}
  return checkNotNull(features){"No feature transport"}.feature(request)
 }
 fun setMuted(value:Boolean){synchronized(lock){if(!closed){muted=value;lock.notifyAll()}}}
 fun setInputEnabled(value:Boolean){synchronized(lock){if(!closed){if(!value){feedbackVersion++;neutralize();transport.clearFeedback(handle)};inputEnabled=value}}}
 private fun neutralize(){
  val session=sessionId?:return
  transport.command(handle,JSONObject().put("type","input").put("session_id",session).put("state",neutralState(lane,slots)).toString())
 }
 /** Acknowledged by the single playback worker, so the old Surface can safely be released. */
 fun setSurface(surface:Surface?){synchronized(lock){
  if(closed||ended)return
  val changed=target!==surface
  if(changed){target=surface;++surfaceVersion;lock.notifyAll();transport.wake(handle)}
  if(Thread.currentThread()===worker){if(changed)replaceOnWorker?.invoke();return}
  // Also when [surface] already is the target: a detach asked for elsewhere may still be releasing the decoder.
  val version=surfaceVersion
  val deadline=System.nanoTime()+2_000_000_000L
  while(!closed&&!ended&&appliedSurfaceVersion<version){
   val remaining=deadline-System.nanoTime();check(remaining>0){"Playback surface replacement timed out"}
   lock.wait(maxOf(1,remaining/1_000_000L))
  }
 }}
 /**
  * Builds this device's playback again on the same Surface, as a Surface replacement does: the audio cushion of
  * [profile] (null keeps it), and the decoder choice, operating rate and audio effects as they are set now. The
  * worker asks an attached host for a key frame. Does not wait.
  */
 fun rebuildPlayback(profile:LatencyProfile?=null){synchronized(lock){
  if(closed||ended)return
  profile?.let{latency?.set(it)}
  surfaceVersion++;lock.notifyAll();transport.wake(handle)
 }}
 fun clearFeedback(){synchronized(lock){if(!closed&&!ended){feedbackVersion++;transport.clearFeedback(handle)}}}
 fun telemetry():ReceiverTelemetry=snapshot
 /** Native metrics without their drop events, which go to [drops]. */
 private fun nativeMetrics(text:String):String {
  if(!text.startsWith("{"))return text
  val value=try{JSONObject(text)}catch(_:Exception){return text}
  if(!value.has("drops"))return text
  drops.recordNative(value,System.nanoTime());return value.toString()
 }
 fun streamStats():StreamStats? {
  val network=transport.stats(handle)?.let{runCatching{JSONObject(it)}.getOrNull()}?:return null
  return StreamStats(generation,network,snapshot,drops)
 }
 /**
  * Ends this session with a close of the game: picture, sound and input stop at once, and the connection stays until the
  * host has the close ([received] runs then, on this thread) and has answered it. Blocks; call it off the main thread.
  * The host carries the close out whatever becomes of this app once it is received.
  */
 fun closeGame(received:()->Unit={}):CloseAnswer {
  val over=synchronized(lock){(closed||ended).also{if(!it){neutralize();closingGame=true;closed=true;callbackVersion++;listener=null;lock.notifyAll()}}}
  // Outside the lock: the worker needs it to end.
  if(over){close();return CloseAnswer(false)}
  hangCheck.cancel(false)
  features?.close();transport.clearFeedback(handle)
  try{
   val got=transport.closeGame(handle)
   if(got)received()
   if(Thread.currentThread()!==worker&&!hungEnd)worker.join(2000)
   return CloseAnswer(got,if(got)transport.closeAnswer(handle) else null)
  }finally{closingGame=false;closeNative()}
 }
 override fun close(){
  synchronized(lock){if(closed)return;neutralize();closed=true;callbackVersion++;listener=null;lock.notifyAll()}
  hangCheck.cancel(false)
  features?.close();transport.clearFeedback(handle);closeNative()
  if(Thread.currentThread()===worker)retireOnWorker?.invoke()
  // A worker stuck in a codec call is left behind: it exits once the call returns.
  if(Thread.currentThread()!==worker&&!hungEnd){worker.join(2000);check(!worker.isAlive||codecWatch.open){"Receiver worker did not terminate"}}
 }
 /** At most 64 KiB of UTF-8; a string of up to a third of that in chars fits without encoding it. */
 private fun fits(action:String)=action.length<=MAX_COMMAND_BYTES/3||action.toByteArray(Charsets.UTF_8).size<=MAX_COMMAND_BYTES
 /** Not while [closeGame] waits for the host. */
 private fun closeNative(){if(!closingGame&&nativeClosed.compareAndSet(false,true))transport.close(handle)}
 private fun callback(feedback:Long?=null,action:(Listener)->Unit){
  val version:Long;val destination:Executor
  synchronized(lock){if(closed||ended||listener==null||feedback!=null&&(!inputEnabled||feedback!=feedbackVersion))return;version=callbackVersion;destination=executor}
  dispatch(version,destination,feedback,action)
 }
 private fun dispatch(version:Long,destination:Executor,feedback:Long?,action:(Listener)->Unit){
  destination.execute{
   // Admission is atomic with Close/listener/input replacement. Once admitted,
   // application code is in flight; it must not retain the worker's monitor.
   val recipient=synchronized(lock){
    if(closed||version!=callbackVersion||feedback!=null&&(!inputEnabled||feedback!=feedbackVersion))null else listener
   }
   recipient?.let(action)
  }
 }
 private fun runWorker(){
  var player:ReceiverPlayback?=null;var applied=-1L;var appliedMute:Boolean?=null
  var common=false;var video=VideoStream("h264",1280,720,30,false);var negotiated:VideoStream?=null;var audio=AudioStream()
  // A stream or a watch is attached: media flows. Input (sessionId) is the stream's alone.
  var attached=false
  var watchSession:String?=null
  var prior=emptyTelemetry();var measuredNs=0L;var surfaceResets=0L;var withoutSurface=0L;var bytes=0L;var windowStart=System.nanoTime();var bitrate:Long?=null
  // Audio the player's own thread took from the transport, for the bitrate and the watchdog here.
  var laneAttached=false;val laneBytes=AtomicLong();val laneHeardNs=AtomicLong()
  val audioSource={wait:Long,queuedNs:Long->transport.pollAudio(handle,wait,queuedNs)?.also{laneHeardNs.set(System.nanoTime());laneBytes.addAndGet(it.size.toLong())}}
  fun retire(){
   val retiring=player?:return;player=null;appliedMute=null
   // Detached first: the worker takes audio again (and drops it) until the next player attaches.
   if(laneAttached){laneAttached=false;transport.audioLane(handle,false)}
   try{prior=add(prior,retiring.finalTelemetry())}finally{codec{retiring.close()};watched=null}
  }
  // The player is the worker's alone, so decoder release and AudioTrack builds run outside the lock the UI thread's input takes.
  fun reconcileSurface(){
   val version:Long;val surface:Surface?;val mute:Boolean
   synchronized(lock){version=surfaceVersion;surface=target;mute=muted}
   if(applied!=version){
    if(player!=null)surfaceResets++
    retire();surface?.let{
     val setupStart=System.nanoTime()
     val created=playbackFactory(it);player=created;watched=created;created.watchCodec{codecWatch.mark(System.nanoTime())}
     created.configureAudio(audio);codec{created.configureClock(common);created.configureVideo(video)}
     // Nothing else runs on the worker meanwhile: a slow decoder start shows here, not only as a long worker_diag loop.
     android.util.Log.i("MygsPlayback","decoder_setup ms=${(System.nanoTime()-setupStart)/1_000_000}")
     // Audio then skips the worker: a decoder flush, configure or recovery here cannot hold it back.
     if(created.takeAudio(audioSource))laneAttached=transport.audioLane(handle,true)
     // A decoder that starts mid-stream waits for a key frame the host sends only when asked.
     if(attached)transport.command(handle,KEYFRAME_REQUEST)
    }
    // Acknowledged only after the old decoder let go, so the caller may release its Surface.
    applied=version;synchronized(lock){appliedSurfaceVersion=version;lock.notifyAll()}
   }
   if(appliedMute!=mute){player?.setMuted(mute);appliedMute=mute}
  }
  replaceOnWorker={reconcileSurface()};retireOnWorker={retire()}
  val workerDiagnostics=DiagnosticWindow()
  fun reportMatrix(value:ReceiverTelemetry){
   if(matrixDiagnostics&&value.renderedFrames>0)android.util.Log.i("MygsPlayback",
    "matrix_play frames_decoded=${value.decodedFrames} frames_dropped=${value.droppedFrames+value.rendererDroppedFrames} freezes=${value.freezes}")
  }
  // A 5 ms Opus chunk is 240 frames of stereo S16, plus tag and optional PTS.
  val pcm=ByteArray(1+240*4)
  val timedPcm=ByteArray(9+240*4)
  val videoHeader=ByteArray(5)
  val watchdog=VideoWatchdog()
  var workerLastNs=System.nanoTime()
  try {
   while(true){
    val workerNow=System.nanoTime()
    workerDiagnostics.sample(workerNow,(workerNow-workerLastNs).coerceAtLeast(0))?.let{android.util.Log.i("MygsPlayback","worker_diag loops=${it.samples} maxLoopMs=${it.maxDurationNs/1_000_000.0}")}
    workerLastNs=workerNow
    if(synchronized(lock){closed||ended})break
    reconcileSurface()
    val waitForEvent=transport.waitsForEvents&&player==null&&!attached
    val offered=player?.inputBuffer()
    val packet=transport.poll(handle,pcm,timedPcm,offered,videoHeader,waitForEvent)
    if(waitForEvent)workerLastNs=System.nanoTime()
    val heard=laneBytes.getAndSet(0);if(heard>0){bytes+=heard;watchdog.audio(laneHeardNs.get())}
    if(packet!=null&&packet.isNotEmpty()){
     when(packet[0].toInt()){
      0->{
       val text=String(packet,1,packet.size-1,Charsets.UTF_8);val reply=JSONObject(text)
       val action=reply.optString("mygs_action");val ok=reply.optBoolean("ok")
       val detaches=ok&&action in listOf("close","disconnect")
       synchronized(lock){
        if(ok)when(action){
         "stream"->{feedbackVersion++;watchSession=null;sessionId=(reply.opt("session_id") as? String)?.takeIf{it.isNotEmpty()}}
         "watch"->{feedbackVersion++;sessionId=null;watchSession=(reply.opt("session_id") as? String)?.takeIf{it.isNotEmpty()}}
         "screen_role"->if(reply.optString("role")=="lead"&&watchSession!=null){
          feedbackVersion++;sessionId=watchSession;watchSession=null
         }
        }
        if(detaches){sessionId=null;watchSession=null}
       }
       // Worker state and the player need no lock: only the worker touches them.
       // A viewer's media is built from its watch reply as a stream's is: audio format, clock and the stall check.
       if(ok&&action in listOf("stream","watch")){
        attached=true;watchdog.start(System.nanoTime(),VideoWatchdog.pictures(snapshot),reply.optBoolean("audio_off"));common=reply.optString("capture_clock")=="common";audio=AudioStream.fromReply(reply);player?.configureAudio(audio);codec{player?.configureClock(common)}
        // The transport held the lane at this reply: the format is set, so the audio thread may take audio again.
        if(laneAttached)transport.audioLane(handle,true)
       }
       reply.optJSONObject("video")?.let{video=VideoStream.fromReply(it,if(action in listOf("stream","watch"))HdrStatic.fromReply(reply.optJSONObject("hdr_metadata")) else negotiated?.hdrStatic);negotiated=video;codec{player?.configureVideo(video)}}
       if(action=="stream_format"&&ok){
        val current=checkNotNull(negotiated.takeIf{sessionId!=null}){"Stream format without an active attachment"}
        // A live-format-v1 host also names a new codec and HDR mode.
        video=current.copy(codec=reply.optString("codec",current.codec),hdr=if(reply.has("hdr"))reply.getBoolean("hdr") else current.hdr,
         width=reply.getInt("width"),height=reply.getInt("height"),fps=reply.getInt("fps"))
        negotiated=video
        codec{player?.configureVideo(video)}
        watchdog.release(System.nanoTime())
       }
       if(action=="capture_status"&&reply.optString("state")=="waiting")watchdog.hold(System.nanoTime())
       if(action=="decoder_failed"&&!ok)player?.codecFallbackRefused()
       if(detaches){attached=false;negotiated=null;watchdog.stop()}
       callback{it.onControl(generation,text)}
       if(reply.optString("mygs_action") in listOf("session_ended","connection_error"))break
      }
      1->if(packet===videoHeader&&offered!=null){
       val size=((packet[1].toInt()and 255)shl 24)or((packet[2].toInt()and 255)shl 16)or((packet[3].toInt()and 255)shl 8)or(packet[4].toInt()and 255)
       offered.clear();offered.limit(size);bytes+=size;watchdog.packet(System.nanoTime());codec{player?.video(offered)}
      }else{bytes+=packet.size;watchdog.packet(System.nanoTime());if(player==null)withoutSurface++;codec{player?.video(packet)}}
      2->{bytes+=packet.size;watchdog.audio(System.nanoTime());if(packet===pcm)player?.audioBorrowed(packet,false)else player?.audio(packet)}
      3->{bytes+=packet.size;watchdog.audio(System.nanoTime());if(packet===timedPcm)player?.audioBorrowed(packet,true)else player?.audioTimed(packet)}
      4->{
       val event=JSONObject(String(packet,1,packet.size-1,Charsets.UTF_8))
       val received=android.os.SystemClock.elapsedRealtime()-event.optLong("_mygs_queue_age_ms",0).coerceIn(0,60000)
       val feedback=synchronized(lock){feedbackVersion}
       callback(feedback){
        event.put("_mygs_queue_age_ms",(android.os.SystemClock.elapsedRealtime()-received).coerceAtLeast(0));it.onFeedback(generation,event.toString())
       }
      }
      5->{val metrics=nativeMetrics(String(packet,1,packet.size-1,Charsets.UTF_8));codec{player?.videoDiscontinuity(metrics)}}
      7->android.util.Log.i("MygsPlayback",String(packet,1,packet.size-1,Charsets.UTF_8))
      6->{
       val diagnostic=nativeMetrics(String(packet,1,packet.size-1,Charsets.UTF_8))
       android.util.Log.i("MygsPlayback",if(diagnostic.startsWith("cpu "))diagnostic else "Video native "+diagnostic)
      }
     }
    }
    // Idle time is spent blocked on the decoder, so a finished frame is shown at once, not on the next 2 ms tick.
    val waited=codec{player?.drain(if(packet==null)2000 else 0)}?:false
    player?.takeDrops()?.forEach(drops::record)
    if(player?.takeKeyframeRequest()==true)transport.command(handle,KEYFRAME_REQUEST)
    if(player?.takeSpsPatch()==true)transport.command(handle,SPS_PATCH)
    if(player?.takeCodecFallback()==true)transport.command(handle,DECODER_FAILED)
    // The reading is built ten times a second, not on every pass: the loop runs per packet and each reading allocates.
    val sampleNs=System.nanoTime()
    if(sampleNs-measuredNs>=MEASURE_NS){
     measuredNs=sampleNs
     val measured=add(prior,player?.telemetry()?:emptyTelemetry()).let{it.copy(droppedFrames=it.droppedFrames+withoutSurface,decoderResets=it.decoderResets+surfaceResets)}
     // Measured over the last second, so a stats overlay shows the current rate.
     val elapsed=sampleNs-windowStart
     if(elapsed>=1_000_000_000L){reportMatrix(measured);drops.takeLines().forEach{android.util.Log.i("MygsPlayback",it)};bitrate=if(bytes==0L)null else (bytes*8_000_000_000.0/elapsed).toLong();bytes=0;windowStart+=elapsed}
     snapshot=measured.copy(bitrateBitsPerSecond=bitrate,video=negotiated)
     // Not while no picture can show (no surface yet) or the decoder recovery climbs: the keyframe check would blame the stream.
     if(player?.recovering()!=false)watchdog.pause(sampleNs,VideoWatchdog.pictures(measured))
     else watchdog.check(sampleNs,VideoWatchdog.pictures(measured))?.let{throw StreamStalled(it)}
    }
    if(packet==null&&!waited&&!waitForEvent)synchronized(lock){if(!closed)lock.wait(2)}
   }
  }catch(e:Exception){callback{it.onError(generation,e.message?:"Receiver failed",(e as? StreamEnded)?.reason)}}
  finally{
   try{
    retire()
    snapshot=prior.copy(droppedFrames=prior.droppedFrames+withoutSurface,
     decoderResets=prior.decoderResets+surfaceResets,queuedBytes=0,decodeUs=null,receiveToPresentUs=null,bitrateBitsPerSecond=bitrate,video=negotiated)
    reportMatrix(snapshot)
   }finally{
    hangCheck.cancel(false)
    synchronized(lock){replaceOnWorker=null;retireOnWorker=null;sessionId=null;ended=true;closeNative();features?.close();lock.notifyAll()}
   }
  }
 }
 companion object {
  private val nextGeneration=AtomicLong()
  /** One thread for every session's hang check: it wakes four times a second and does nothing else. */
  private val hangWatcher by lazy{java.util.concurrent.Executors.newSingleThreadScheduledExecutor{Thread(it,"mygs-codec-watch").apply{isDaemon=true}}}
  private val HUNG_WORDS="A decoder call did not return for ${CodecCallWatch.LIMIT_S} seconds"
  private const val KEYFRAME_REQUEST="""{"type":"request_keyframe"}"""
  /** The native receiver patches the H.264 SPS from now on and asks for a key frame that carries one. */
  private const val SPS_PATCH="""{"type":"sps_patch"}"""
  /** The decoder gave up on its codec: a host listing live-format-v1 steps down, else the stream ends. */
  private const val DECODER_FAILED="""{"type":"decoder_failed"}"""
  private const val MEASURE_NS=100_000_000L
  private const val MAX_COMMAND_BYTES=65536
  private fun emptyTelemetry()=ReceiverTelemetry(0,0,null,0,0,0,0,0,null)
  private fun add(a:ReceiverTelemetry,b:ReceiverTelemetry)=ReceiverTelemetry(a.renderedFrames+b.renderedFrames,a.droppedFrames+b.droppedFrames,null,b.queuedBytes,a.audioUnderflows+b.audioUnderflows,a.decoderResets+b.decoderResets,a.decoderInputUnavailable+b.decoderInputUnavailable,a.gatedVideoFrames+b.gatedVideoFrames,null,decodeUs=b.decodeUs,receiveToPresentUs=b.receiveToPresentUs,decodedFrames=a.decodedFrames+b.decodedFrames,rendererDroppedFrames=a.rendererDroppedFrames+b.rendererDroppedFrames,freezes=a.freezes+b.freezes,lastFreezeMs=b.lastFreezeMs.takeIf{b.freezes>0}?:a.lastFreezeMs,lowFps=b.lowFps?:a.lowFps,worstFrameMs=b.worstFrameMs?:a.worstFrameMs,decoder=b.decoder?:a.decoder,decoderSoftware=if(b.decoder!=null)b.decoderSoftware else a.decoderSoftware)
 }
}
