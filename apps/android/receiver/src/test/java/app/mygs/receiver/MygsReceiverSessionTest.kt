package app.mygs.receiver

import android.view.Surface
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.util.concurrent.*
import java.util.concurrent.atomic.AtomicInteger

class MygsReceiverSessionTest {
 private class Wire:ReceiverTransport {
  val packets=LinkedBlockingQueue<ByteArray>();val commands=CopyOnWriteArrayList<String>();var closed=0
  override fun open(address:String,certificate:ByteArray)=42L
  override fun poll(handle:Long,pcm:ByteArray,timedPcm:ByteArray,video:java.nio.ByteBuffer?,videoHeader:ByteArray,wait:Boolean)=packets.poll()
  override fun command(handle:Long,action:String):Boolean {commands.add(action);return true}
  override fun clearFeedback(handle:Long){}
  override fun close(handle:Long){order+="close";closed++}
  val order=CopyOnWriteArrayList<String>();@Volatile var takesClose=true
  override fun closeGame(handle:Long):Boolean{order+="closeGame";return takesClose}
  override fun closeAnswer(handle:Long):String?{order+="closeAnswer";return """{"ok":true}"""}
  fun reply(text:String){packets.put(byteArrayOf(0)+text.toByteArray())}
  /** Audio for the player's own thread; [lane] records each attach and detach. */
  val audio=LinkedBlockingQueue<ByteArray>();val lane=CopyOnWriteArrayList<Boolean>()
  override fun audioLane(handle:Long,attached:Boolean):Boolean{lane.add(attached);return true}
  override fun pollAudio(handle:Long,waitMs:Long,queuedNs:Long):ByteArray?=audio.poll(waitMs,TimeUnit.MILLISECONDS)
 }
 private class Player(private val failAt:String?=null,private val hold:()->Unit={},private val closing:()->Unit={},private val takes:Boolean=false,private val draining:()->Unit={}):ReceiverPlayback {
  @Volatile var source:((Long,Long)->ByteArray?)?=null
  override fun takeAudio(source:(Long,Long)->ByteArray?)=takes.also{if(it)this.source=source}
  val queue=VideoInputQueue();var attenuated=false;var closed=0
  val operations=CopyOnWriteArrayList<Triple<String,VideoStream?,Thread>>()
  /** Decode and receive-to-present means, as the decoder's last window. */
  @Volatile var timing:Pair<Long,Long>?=null
  val audioFormats=CopyOnWriteArrayList<AudioStream>()
  override fun configureAudio(audio:AudioStream){audioFormats.add(audio)}
  override fun configureClock(isCommon:Boolean){hold();if(failAt=="clock")error("clock setup failure")}
  override fun configureVideo(video:VideoStream){if(failAt=="video")error("video setup failure");operations.add(Triple("configure",video,Thread.currentThread()))}
  override fun setMuted(value:Boolean){attenuated=value}
  override fun video(packet:ByteArray){queue.enqueue(packet);operations.add(Triple("video",null,Thread.currentThread()))}
  override fun videoDiscontinuity(metrics:String){queue.discontinuity()}
  override fun audio(packet:ByteArray){}
  override fun audioTimed(packet:ByteArray){}
  override fun drain(waitUs:Long):Boolean{draining();return false}
  @Volatile var hungs=0
  override fun hung(){hungs++}
  @Volatile var mark:()->Unit={}
  override fun watchCodec(mark:()->Unit){this.mark=mark}
  override fun telemetry()=ReceiverTelemetry(0,queue.dropped,null,queue.queuedBytes.toLong(),0,queue.discontinuities,queue.inputUnavailable,queue.gated,null,decodeUs=timing?.first,receiveToPresentUs=timing?.second)
  override fun close(){closing();closed++}
  @Volatile var fallback=false
  override fun takeCodecFallback()=fallback.also{fallback=false}
 }
 private class Listener:MygsReceiverSession.Listener {
  val replies=CopyOnWriteArrayList<String>()
  override fun onControl(generation:Long,json:String){replies.add(json)}
  override fun onFeedback(generation:Long,json:String){}
  override fun onError(generation:Long,message:String){throw AssertionError(message)}
 }
 private fun waitFor(test:()->Boolean){val until=System.nanoTime()+TimeUnit.SECONDS.toNanos(3);while(!test()){if(System.nanoTime()>until)fail("Worker did not reach expected state");Thread.sleep(2)}}
 private fun session(wire:Wire,players:MutableList<Player>,listener:Listener=Listener(),executor:Executor=Executor{it.run()},takesAudio:Boolean=false) =
  MygsReceiverSession("127.0.0.1:48200",byteArrayOf(1),listener,executor,false,wire,{Player(takes=takesAudio).also{players.add(it)}},null)
 /** The close goes out on the session that plays the game; its connection is let go only after the host has it and answered. */
 @Test fun closingTheGameKeepsTheConnectionUntilTheHostHasTheClose(){
  val wire=Wire();val players=CopyOnWriteArrayList<Player>();val session=session(wire,players)
  session.setSurface(Surface(null as android.graphics.SurfaceTexture?));waitFor{players.size==1}
  val answer=session.closeGame{wire.order+="received"}
  assertEquals(listOf("closeGame","received","closeAnswer","close"),wire.order)
  assertTrue(answer.received);assertEquals("""{"ok":true}""",answer.reply)
  // The picture stopped with it, and a later close of the session changes nothing.
  assertEquals(1,players[0].closed);session.close();assertEquals(1,wire.closed)
  // Asked again, or on a session that is over, it says so: another connection is tried.
  assertFalse(session.closeGame().received)
 }
 @Test fun aCloseTheHostNeverGotIsNotWaitedFor(){
  val wire=Wire().apply{takesClose=false};val session=session(wire,CopyOnWriteArrayList())
  assertFalse(session.closeGame{fail("not received")}.received)
  assertEquals(listOf("closeGame","close"),wire.order)
 }
 @Test fun aPlayerThatTakesAudioAttachesTheLaneForItsLifeAndItsAudioCountsInTheBitrate() {
  val wire=Wire();val players=CopyOnWriteArrayList<Player>();val session=session(wire,players,takesAudio=true)
  try{
   session.setSurface(Surface(null as android.graphics.SurfaceTexture?));waitFor{players.size==1}
   assertEquals(listOf(true),wire.lane)
   // The player's thread takes audio straight from the transport; the worker still counts it.
   wire.audio.put(ByteArray(1000){2})
   assertEquals(1000,players[0].source!!(0,-1)!!.size)
   waitFor{session.telemetry().bitrateBitsPerSecond!=null}
   // A replacement detaches before the old player closes and attaches for the new one.
   session.setSurface(Surface(null as android.graphics.SurfaceTexture?));waitFor{players.size==2}
   assertEquals(listOf(true,false,true),wire.lane)
   session.setSurface(null);waitFor{players[1].closed==1}
   assertEquals(listOf(true,false,true,false),wire.lane)
  }finally{session.close()}
  assertEquals(false,wire.lane.last())
 }
 @Test fun aStreamReplyAttachesTheHeldLaneAgainOnlyAfterTheNewAudioFormat() {
  val wire=Wire();val players=CopyOnWriteArrayList<Player>();val session=session(wire,players,takesAudio=true)
  try{
   session.setSurface(Surface(null as android.graphics.SurfaceTexture?));waitFor{players.size==1}
   assertEquals(listOf(true),wire.lane)
   // The transport held the lane at this reply; it is attached again once the 5.1 format is set.
   wire.reply("{\"mygs_action\":\"stream\",\"ok\":true,\"session_id\":\"fixture\",\"audio_channels\":6}")
   waitFor{wire.lane.size==2}
   assertEquals(listOf(true,true),wire.lane)
   assertEquals(6,players[0].audioFormats.last().channels)
  }finally{session.close()}
 }
 @Test fun aPlayerThatKeepsAudioOnTheWorkerLeavesTheLaneDetached() {
  val wire=Wire();val players=CopyOnWriteArrayList<Player>();val session=session(wire,players)
  session.setSurface(Surface(null as android.graphics.SurfaceTexture?));waitFor{players.size==1}
  session.close()
  assertTrue(wire.lane.isEmpty())
 }
 @Test fun pollsEnrollmentAndControlWithoutSurfaceAndOwnsOneWorker() {
  val wire=Wire();val players=CopyOnWriteArrayList<Player>();val listener=Listener()
  val session=session(wire,players,listener)
  assertTrue(session.command("{\"type\":\"pair\"}"));wire.reply("{\"mygs_action\":\"pair\",\"ok\":true}")
  waitFor{listener.replies.size==1};assertTrue(players.isEmpty())
  session.close();session.close();assertEquals(1,wire.closed);assertFalse(session.command("{}"))
 }
 @Test fun replacedOrClosedGenerationCannotDeliverQueuedCallbacks() {
  val tasks=LinkedBlockingQueue<Runnable>();val first=Listener();val second=Listener();val wire=Wire()
  val session=session(wire,CopyOnWriteArrayList(),first,Executor{tasks.put(it)})
  wire.reply("{\"ok\":true}");val stale=tasks.poll(3,TimeUnit.SECONDS)!!
  session.setListener(second,Executor{tasks.put(it)});stale.run();assertTrue(first.replies.isEmpty());assertTrue(second.replies.isEmpty())
  wire.reply("{\"ok\":true}");val closing=tasks.poll(3,TimeUnit.SECONDS)!!;session.close();closing.run();assertTrue(second.replies.isEmpty())
 }
 @Test fun surfaceReplacementHasOneOwnerAndFreshReferenceGateAndMute() {
  val wire=Wire();val players=CopyOnWriteArrayList<Player>();val session=session(wire,players)
  session.setMuted(true);val one=Surface(null as android.graphics.SurfaceTexture?);session.setSurface(one);waitFor{players.size==1};waitFor{players[0].attenuated}
  session.setSurface(one);Thread.sleep(20);assertEquals(1,players.size)
  session.setSurface(Surface(null as android.graphics.SurfaceTexture?));waitFor{players.size==2};assertEquals(1,players[0].closed);assertTrue(players[1].attenuated)
  wire.packets.put(byteArrayOf(1)+java.nio.ByteBuffer.allocate(8).putLong(555).array()+byteArrayOf(0,0,1,0x41,1))
  waitFor{players[1].queue.gated==1L};assertEquals(0,players[1].queue.queuedCount)
  session.setSurface(null);waitFor{players[1].closed==1};assertTrue(session.command("{\"type\":\"list\"}"));session.close()
 }
 @Test fun telemetryCarriesTheCurrentDecodersTimingAndNoneWithoutASurface() {
  val wire=Wire();val players=CopyOnWriteArrayList<Player>();val session=session(wire,players)
  assertNull(session.telemetry().decodeUs)
  session.setSurface(Surface(null as android.graphics.SurfaceTexture?));waitFor{players.size==1}
  players[0].timing=4000L to 11000L
  waitFor{session.telemetry().let{it.decodeUs==4000L&&it.receiveToPresentUs==11000L}}
  session.setSurface(null);waitFor{session.telemetry().let{it.decodeUs==null&&it.receiveToPresentUs==null}}
  session.close()
 }
 @Test fun liveFormatReconfiguresBeforeVideoAndFollowsSurfaceReplacement() {
  val wire=Wire();val players=CopyOnWriteArrayList<Player>();val session=session(wire,players)
  try{
   session.setSurface(Surface(null as android.graphics.SurfaceTexture?))
   val initial=VideoStream("hevc",1920,1080,60,true)
   val changed=initial.copy(width=2560,height=1440,fps=30)
   wire.reply("""{"mygs_action":"stream","ok":true,"session_id":"fixture","capture_clock":"common","video":{"codec":"hevc","width":1920,"height":1080,"fps":60,"hdr":true}}""")
   waitFor{session.telemetry().video==initial}
   wire.reply("""{"mygs_action":"stream_format","ok":true,"epoch":4,"width":2560,"height":1440,"fps":30}""")
   wire.packets.put(byteArrayOf(1)+ByteArray(8)+byteArrayOf(0,0,1,0x26,1))
   waitFor{players[0].operations.last().first=="video"}
   val operations=players[0].operations.takeLast(3)
   assertEquals(listOf("configure" to initial,"configure" to changed,"video" to null),operations.map{it.first to it.second})
   assertTrue(operations.all{it.third===operations.first().third&&it.third!==Thread.currentThread()})
   session.setSurface(null)
   val latest=changed.copy(width=1280,height=720,fps=60)
   wire.reply("""{"mygs_action":"stream_format","ok":true,"epoch":5,"width":1280,"height":720,"fps":60}""")
   waitFor{session.telemetry().video==latest}
   session.setSurface(Surface(null as android.graphics.SurfaceTexture?))
   assertEquals(latest,players[1].operations.single().second)
  }finally{session.close()}
 }
 @Test fun aSurfaceThatArrivesMidStreamAsksForAKeyFrame() {
  val wire=Wire();val players=CopyOnWriteArrayList<Player>();val session=session(wire,players)
  val request="""{"type":"request_keyframe"}"""
  try{
   session.setSurface(Surface(null as android.graphics.SurfaceTexture?));waitFor{players.size==1}
   assertFalse("Nothing to ask for before a stream is attached",wire.commands.contains(request))
   wire.reply("""{"mygs_action":"stream","ok":true,"session_id":"fixture","video":{"codec":"h264","width":1280,"height":720,"fps":60,"hdr":false}}""")
   waitFor{session.sessionId=="fixture"}
   assertFalse(wire.commands.contains(request))
   // The new decoder gates until a key frame, and the host sends one only when asked.
   session.setSurface(Surface(null as android.graphics.SurfaceTexture?));waitFor{players.size==2}
   assertEquals(1,wire.commands.count{it==request})
  }finally{session.close()}
 }
 @Test fun aWatchSetsUpTheViewersAudioAndAsksForAKeyFrameOnANewSurface() {
  val wire=Wire();val players=CopyOnWriteArrayList<Player>();val session=session(wire,players)
  val request="""{"type":"request_keyframe"}"""
  try{
   session.setSurface(Surface(null as android.graphics.SurfaceTexture?));waitFor{players.size==1}
   wire.reply("""{"mygs_action":"watch","ok":true,"session_id":"screen","capture_clock":"common","audio_codec":"opus","audio_channels":6,"video":{"codec":"h264","width":1280,"height":720,"fps":60,"hdr":false}}""")
   waitFor{players[0].audioFormats.lastOrNull()==AudioStream(6,"opus")}
   // Input stays with the screen.
   assertNull(session.sessionId)
   session.setSurface(Surface(null as android.graphics.SurfaceTexture?));waitFor{players.size==2}
   assertEquals(AudioStream(6,"opus"),players[1].audioFormats.last())
   assertEquals(1,wire.commands.count{it==request})
  }finally{session.close()}
 }
 @Test fun aPromotedViewerSendsNeutralInputWhenItsInputGateCloses() {
  val wire=Wire();val listener=Listener()
  val session=session(wire,CopyOnWriteArrayList(),listener)
  try{
   wire.reply("""{"mygs_action":"watch","ok":true,"session_id":"screen"}""")
   waitFor{listener.replies.size==1}
   assertNull(session.sessionId)
   wire.reply("""{"mygs_action":"screen_role","ok":true,"role":"lead"}""")
   waitFor{listener.replies.size==2}
   session.setInputEnabled(false)
   val neutral=wire.commands.map(::JSONObject).single{it.optString("type")=="input"}
   assertEquals("screen",neutral.getString("session_id"))
   assertEquals(0,neutral.getJSONObject("state").getJSONArray("keyboard_keys").length())
  }finally{session.close()}
 }

 @Test fun aRebuildMakesANewPlaybackOnTheSameSurfaceWithTheNewLatencyAndAsksForAKeyFrame() {
  val wire=Wire();val players=CopyOnWriteArrayList<Player>();val built=CopyOnWriteArrayList<LatencyProfile>()
  val latency=java.util.concurrent.atomic.AtomicReference(LatencyProfile.LOW)
  val session=MygsReceiverSession("127.0.0.1:48200",byteArrayOf(1),Listener(),Executor{it.run()},false,wire,{built.add(latency.get());Player().also{players.add(it)}},null,false,latency)
  val request="""{"type":"request_keyframe"}"""
  try{
   // Nothing to rebuild before a Surface: the playback is built once it arrives.
   session.rebuildPlayback(LatencyProfile.BALANCED);Thread.sleep(20);assertTrue(players.isEmpty())
   session.setSurface(Surface(null as android.graphics.SurfaceTexture?));waitFor{players.size==1}
   val video=VideoStream("hevc",1920,1080,60,false)
   wire.reply("""{"mygs_action":"stream","ok":true,"session_id":"fixture","video":{"codec":"hevc","width":1920,"height":1080,"fps":60,"hdr":false}}""")
   waitFor{session.telemetry().video==video}
   session.setMuted(true);waitFor{players[0].attenuated}
   session.rebuildPlayback(LatencyProfile.QUALITY);waitFor{players.size==2}
   assertEquals(1,players[0].closed);assertEquals(0,players[1].closed)
   assertEquals(listOf(LatencyProfile.BALANCED,LatencyProfile.QUALITY),built.toList())
   // The new playback takes the stream as it runs, keeps the mute and waits for a key frame.
   waitFor{players[1].attenuated}
   assertEquals("configure" to video,players[1].operations.first().let{it.first to it.second})
   assertEquals(1,wire.commands.count{it==request})
   // Null keeps the Latency choice.
   session.rebuildPlayback();waitFor{players.size==3};assertEquals(LatencyProfile.QUALITY,built.last())
  }finally{session.close()}
  session.rebuildPlayback(LatencyProfile.LOW);assertEquals(3,players.size)
 }
 @Test fun liveFormatCodecChangeAndDecoderFailureReport() {
  val wire=Wire();val players=CopyOnWriteArrayList<Player>();val errors=CopyOnWriteArrayList<String>()
  val listener=object:MygsReceiverSession.Listener{
   override fun onControl(generation:Long,json:String){}
   override fun onFeedback(generation:Long,json:String){}
   override fun onError(generation:Long,message:String){errors.add(message)}
  }
  val session=MygsReceiverSession("127.0.0.1:48200",byteArrayOf(1),listener,Executor{it.run()},false,wire,{Player().also{players.add(it)}},null)
  try{
   session.setSurface(Surface(null as android.graphics.SurfaceTexture?))
   val initial=VideoStream("av1",1920,1080,60,false)
   wire.reply("""{"mygs_action":"stream","ok":true,"session_id":"fixture","capture_clock":"common","video":{"codec":"av1","width":1920,"height":1080,"fps":60,"hdr":false}}""")
   waitFor{session.telemetry().video==initial}
   // The decoder gave up: the worker reports it once.
   players[0].fallback=true
   waitFor{wire.commands.contains("""{"type":"decoder_failed"}""")}
   // A host stepping down sends the new codec in the format: the player is reconfigured for it.
   wire.reply("""{"mygs_action":"stream_format","ok":true,"epoch":4,"width":1920,"height":1080,"fps":60,"codec":"hevc","hdr":false}""")
   waitFor{session.telemetry().video==initial.copy(codec="hevc")}
   assertEquals("configure" to initial.copy(codec="hevc"),players[0].operations.last().let{it.first to it.second})
   // A refusal ends the stream as a decoder failure always did.
   wire.reply("""{"mygs_action":"decoder_failed","ok":false}""")
   waitFor{errors.isNotEmpty()}
  }finally{session.close()}
 }
 @Test fun aClosedSessionReportsNoDecoderTiming() {
  val wire=Wire();val players=CopyOnWriteArrayList<Player>();val session=session(wire,players)
  session.setSurface(Surface(null as android.graphics.SurfaceTexture?));waitFor{players.size==1}
  players[0].timing=4000L to 11000L
  waitFor{session.telemetry().decodeUs==4000L}
  session.close()
  session.telemetry().let{assertNull(it.decodeUs);assertNull(it.receiveToPresentUs)}
 }
 @Test fun neutral_snapshot_has_lane_slots_released() {
  val wire=Wire();val session=session(wire,CopyOnWriteArrayList());wire.reply("{\"mygs_action\":\"stream\",\"ok\":true,\"session_id\":\"fixture\"}")
  waitFor{session.sessionId=="fixture"}
  session.setInputEnabled(false);assertFalse(JSONObject(wire.commands.last()).getJSONObject("state").has("controllers"))
  session.setInputEnabled(true)
  val lane=ControllerLane(stableIdentity("install","pad"));lane.arrive(ControllerType.XBOX,Capabilities(false,false,true));lane.accepted(JSONObject("{\"emulators\":[[0,\"xbox\"]]}"))
  session.lane=lane;session.setInputEnabled(false)
  val state=JSONObject(wire.commands.last()).getJSONObject("state");val slot=state.getJSONArray("controllers").getJSONObject(0)
  assertEquals(0,slot.getInt("slot"));assertEquals(1L,slot.getLong("generation"))
  assertEquals(0,slot.getJSONObject("state").getInt("buttons"));assertEquals(state.getJSONObject("controller").toString(),slot.getJSONObject("state").toString())
  session.close()
 }
 @Test fun disabledInputNeutralizesEverySourceAndCannotBeBypassedThroughCommand() {
  val wire=Wire();val session=session(wire,CopyOnWriteArrayList());wire.reply("{\"mygs_action\":\"stream\",\"ok\":true,\"session_id\":\"fixture\"}")
  waitFor{session.sessionId=="fixture"};session.setInputEnabled(false)
  val neutral=JSONObject(wire.commands.last());assertEquals("input",neutral.getString("type"));assertEquals(0,neutral.getJSONObject("state").getJSONObject("controller").getInt("buttons"))
  assertFalse(session.command("{\"type\":\"input\",\"session_id\":\"fixture\",\"state\":{\"mouse_buttons\":1}}"))
  assertTrue(session.command("{\"type\":\"status\"}"));session.setInputEnabled(true);assertTrue(session.command("{\"type\":\"input\"}"));session.close()
 }
 @Test fun inputIsSentUnparsedYetStillGatedAndBounded() {
  val wire=Wire();val session=session(wire,CopyOnWriteArrayList())
  val input="{\"type\":\"input\",\"session_id\":\"fixture\",\"state\":{}}"
  assertTrue(session.input(input));assertEquals(input,wire.commands.last())
  session.setInputEnabled(false);assertFalse(session.input(input));session.setInputEnabled(true)
  // 64 KiB of UTF-8 at most, counted in bytes: 30 000 two-byte characters fit, 40 000 do not.
  assertTrue(session.input("\u00e9".repeat(30_000)));assertFalse(session.input("\u00e9".repeat(40_000)))
  assertFalse(session.command("{\"type\":\"status\",\"pad\":\""+"\u00e9".repeat(40_000)+"\"}"))
  session.close();assertFalse(session.input(input))
 }
 @Test fun directWorkerCallbackCanDetachSurfaceBeforeReleasingIt() {
  val wire=Wire();val players=CopyOnWriteArrayList<Player>();val detached=CountDownLatch(1);var closedAtReturn=-1
  lateinit var session:MygsReceiverSession
  val listener=object:MygsReceiverSession.Listener {
   override fun onControl(generation:Long,json:String){session.setSurface(null);closedAtReturn=players[0].closed;detached.countDown()}
   override fun onFeedback(generation:Long,json:String){}
   override fun onError(generation:Long,message:String){}
  }
  session=MygsReceiverSession("127.0.0.1:48200",byteArrayOf(1),listener,Executor{it.run()},false,wire,{Player().also{players.add(it)}},null)
  session.setSurface(Surface(null as android.graphics.SurfaceTexture?));wire.reply("{\"ok\":true}")
  assertTrue(detached.await(3,TimeUnit.SECONDS));assertEquals("setSurface(null) must acknowledge decoder release even on worker callbacks",1,closedAtReturn);session.close()
 }

 @Test fun controllerReplacementAndInputGateFenceQueuedFeedback() {
  val wire=Wire();val tasks=LinkedBlockingQueue<Runnable>();val feedback=AtomicInteger()
  val listener=object:MygsReceiverSession.Listener {
   override fun onControl(generation:Long,json:String){}
   override fun onFeedback(generation:Long,json:String){feedback.incrementAndGet()}
   override fun onError(generation:Long,message:String){}
  }
  val session=MygsReceiverSession("127.0.0.1:48200",byteArrayOf(1),listener,Executor{tasks.put(it)},false,wire,{Player()},null)
  wire.packets.put(byteArrayOf(4)+"{\"kind\":\"rumble\"}".toByteArray());val stale=tasks.poll(3,TimeUnit.SECONDS)!!
  session.clearFeedback();stale.run();assertEquals(0,feedback.get())
  wire.packets.put(byteArrayOf(4)+"{\"kind\":\"rumble\"}".toByteArray());val gated=tasks.poll(3,TimeUnit.SECONDS)!!
  session.setInputEnabled(false);gated.run();assertEquals(0,feedback.get());session.close()
 }

 private fun listenerCanCloseOn(executor:Executor,packetKind:Int) {
  val wire=Wire();val finished=CountDownLatch(1);val failure=java.util.concurrent.atomic.AtomicReference<Throwable>()
  lateinit var session:MygsReceiverSession
  fun closeInCallback(){try{session.close()}catch(error:Throwable){failure.set(error)}finally{finished.countDown()}}
  val listener=object:MygsReceiverSession.Listener {
   override fun onControl(generation:Long,json:String){closeInCallback()}
   override fun onFeedback(generation:Long,json:String){closeInCallback()}
   override fun onError(generation:Long,message:String){failure.set(AssertionError(message));finished.countDown()}
  }
  session=MygsReceiverSession("127.0.0.1:48200",byteArrayOf(1),listener,executor,false,wire,{Player()},null)
  try {
   wire.packets.put(byteArrayOf(packetKind.toByte())+"{\"ok\":true,\"kind\":\"rumble\"}".toByteArray())
   assertTrue("Listener must finish closing its session",finished.await(3,TimeUnit.SECONDS))
   assertNull("Callback Close must not retain the worker monitor",failure.get())
   assertEquals(1,wire.closed);assertFalse(session.command("{\"type\":\"status\"}"))
  }finally{session.close()}
 }
 @Test fun suppliedExecutorListenerCanCloseSessionWithoutHoldingWorkerMonitor() {
  val callbacks=Executors.newSingleThreadExecutor()
  try{listenerCanCloseOn(callbacks,0);listenerCanCloseOn(callbacks,4)}finally{callbacks.shutdownNow()}
 }
 @Test fun directWorkerListenerCanCloseSessionReentrantly() {
  listenerCanCloseOn(Executor{it.run()},0);listenerCanCloseOn(Executor{it.run()},4)
 }
 @Test fun playbackSetupFailureClosesOwnedPlayerExactlyOnceAndReleasesNativeHandle() {
  for(failAt in listOf("clock","video")){
   val wire=Wire();val player=Player(failAt);val errors=CopyOnWriteArrayList<String>()
   val listener=object:MygsReceiverSession.Listener {
    override fun onControl(generation:Long,json:String){}
    override fun onFeedback(generation:Long,json:String){}
    override fun onError(generation:Long,message:String){errors.add(message)}
   }
   val session=MygsReceiverSession("127.0.0.1:48200",byteArrayOf(1),listener,Executor{it.run()},false,wire,{player},null)
   try{
    session.setSurface(Surface(null as android.graphics.SurfaceTexture?))
    assertEquals(listOf("$failAt setup failure"),errors)
    assertEquals("Playback must be owned before $failAt configuration",1,player.closed)
    assertEquals(1,wire.closed);assertFalse(session.command("{\"type\":\"status\"}"))
   }finally{session.close()}
   assertEquals("Session Close must not close failed setup twice",1,player.closed);assertEquals(1,wire.closed)
  }
 }

 @Test fun closeAllowsAnAdmittedApplicationCallbackToFinishWithoutWaitingForIt() {
  val callbacks=Executors.newSingleThreadExecutor();val closer=Executors.newSingleThreadExecutor()
  val admitted=CountDownLatch(1);val release=CountDownLatch(1);val completed=CountDownLatch(1);val wire=Wire()
  val listener=object:MygsReceiverSession.Listener {
   override fun onControl(generation:Long,json:String){admitted.countDown();try{release.await(3,TimeUnit.SECONDS)}finally{completed.countDown()}}
   override fun onFeedback(generation:Long,json:String){}
   override fun onError(generation:Long,message:String){}
  }
  val session=MygsReceiverSession("127.0.0.1:48200",byteArrayOf(1),listener,callbacks,false,wire,{Player()},null)
  try{
   wire.reply("{\"ok\":true}");assertTrue(admitted.await(3,TimeUnit.SECONDS))
   closer.submit{session.close()}.get(500,TimeUnit.MILLISECONDS)
   assertEquals("Close must not wait for arbitrary admitted application code",1L,completed.count)
   assertEquals(1,wire.closed);assertFalse(session.command("{\"type\":\"status\"}"))
   release.countDown();assertTrue(completed.await(3,TimeUnit.SECONDS))
  }finally{release.countDown();session.close();callbacks.shutdownNow();closer.shutdownNow()}
 }

 @Test fun feedbackReceivedWhileDisabledCannotQueueForLaterReenable() {
  val wire=Wire();val tasks=LinkedBlockingQueue<Runnable>();val delivered=AtomicInteger()
  val listener=object:MygsReceiverSession.Listener {
   override fun onControl(generation:Long,json:String){}
   override fun onFeedback(generation:Long,json:String){delivered.incrementAndGet()}
   override fun onError(generation:Long,message:String){}
  }
  val session=MygsReceiverSession("127.0.0.1:48200",byteArrayOf(1),listener,Executor{tasks.put(it)},false,wire,{Player()},null)
  try{
   session.setInputEnabled(false);wire.packets.put(byteArrayOf(4)+"{\"kind\":\"rumble\"}".toByteArray())
   wire.reply("{\"ok\":true}");val first=tasks.poll(3,TimeUnit.SECONDS)!!
   session.setInputEnabled(true);first.run();assertEquals("Disabled feedback must be discarded when received, not queued until re-enable",0,delivered.get())
  }finally{session.close()}
 }
 // Decoder release and AudioTrack builds can take long on the TV: the UI thread's input must not wait for them.
 @Test fun slowPlaybackSetupDoesNotBlockInputCommands() {
  val wire=Wire();val players=CopyOnWriteArrayList<Player>();val blocking=java.util.concurrent.atomic.AtomicBoolean()
  val entered=java.util.concurrent.Semaphore(0);var release=CountDownLatch(1)
  val hold:()->Unit={if(blocking.get()){entered.release();release.await(3,TimeUnit.SECONDS)}}
  val session=MygsReceiverSession("127.0.0.1:48200",byteArrayOf(1),Listener(),Executor{it.run()},false,wire,{Player(hold=hold).also{players.add(it)}},null)
  val sender=Executors.newSingleThreadExecutor()
  try{
   session.setSurface(Surface(null as android.graphics.SurfaceTexture?));waitFor{players.size==1}
   blocking.set(true)
   // An attach reply configures the clock on the worker.
   wire.reply("""{"mygs_action":"stream","ok":true,"session_id":"fixture"}""");assertTrue(entered.tryAcquire(3,TimeUnit.SECONDS))
   assertTrue(sender.submit<Boolean>{session.command("{\"type\":\"status\"}")}.get(500,TimeUnit.MILLISECONDS))
   sender.submit{session.setMuted(true)}.get(500,TimeUnit.MILLISECONDS)
   blocking.set(false);release.countDown();waitFor{players[0].attenuated}
   // A rebuild retires and builds the playback on the worker the same way.
   release=CountDownLatch(1);blocking.set(true)
   session.rebuildPlayback();assertTrue(entered.tryAcquire(3,TimeUnit.SECONDS))
   assertTrue(sender.submit<Boolean>{session.command("{\"type\":\"status\"}")}.get(500,TimeUnit.MILLISECONDS))
   blocking.set(false);release.countDown();waitFor{players.size==2}
  }finally{blocking.set(false);release.countDown();sender.shutdownNow();session.close()}
 }
 // A codec call that never returns: the watcher ends the stream once, and the stuck worker's later output is dropped.
 @Test fun aCodecCallThatNeverReturnsEndsTheStreamOnceAsDecoderHung() {
  val wire=Wire();val players=CopyOnWriteArrayList<Player>();val stuck=java.util.concurrent.atomic.AtomicBoolean();val release=CountDownLatch(1)
  val errors=CopyOnWriteArrayList<String?>();val controls=CopyOnWriteArrayList<String>()
  val listener=object:MygsReceiverSession.Listener {
   override fun onControl(generation:Long,json:String){controls.add(json)}
   override fun onFeedback(generation:Long,json:String){}
   override fun onError(generation:Long,message:String){}
   override fun onError(generation:Long,message:String,reason:String?){errors.add(reason)}
  }
  val drain:()->Unit={if(stuck.get())release.await(10,TimeUnit.SECONDS)}
  val session=MygsReceiverSession("127.0.0.1:48200",byteArrayOf(1),listener,Executor{it.run()},false,wire,{Player(draining=drain).also{players.add(it)}},null)
  try{
   session.setSurface(Surface(null as android.graphics.SurfaceTexture?));waitFor{players.size==1}
   wire.reply("""{"mygs_action":"stream","ok":true,"session_id":"fixture"}""");waitFor{session.sessionId=="fixture"}
   val start=System.nanoTime();stuck.set(true)
   waitFor{errors.isNotEmpty()}
   assertTrue(System.nanoTime()-start<TimeUnit.SECONDS.toNanos(3))
   assertEquals(listOf<String?>(StreamEnded.DECODER_HUNG),errors.toList())
   assertEquals(1,players[0].hungs);assertEquals(1,wire.closed);assertFalse(session.command("{\"type\":\"status\"}"))
   // The worker is still stuck: Close neither waits for it nor throws.
   val closing=System.nanoTime();session.close()
   assertTrue(System.nanoTime()-closing<TimeUnit.MILLISECONDS.toNanos(500))
   // The call returns late: its output and its end reach nobody, and the player is still closed.
   wire.reply("{\"ok\":true}");stuck.set(false);release.countDown()
   waitFor{players[0].closed==1};Thread.sleep(300)
   assertEquals(1,errors.size);assertEquals(1,controls.size);assertEquals(1,players[0].hungs)
  }finally{release.countDown();session.close()}
 }
 @Test fun shortCodecCallsNeverEndTheStream() {
  val wire=Wire();val players=CopyOnWriteArrayList<Player>();val errors=CopyOnWriteArrayList<String?>()
  val listener=object:MygsReceiverSession.Listener {
   override fun onControl(generation:Long,json:String){}
   override fun onFeedback(generation:Long,json:String){}
   override fun onError(generation:Long,message:String){}
   override fun onError(generation:Long,message:String,reason:String?){errors.add(reason)}
  }
  val session=MygsReceiverSession("127.0.0.1:48200",byteArrayOf(1),listener,Executor{it.run()},false,wire,{Player(draining={Thread.sleep(50)}).also{players.add(it)}},null)
  try{
   session.setSurface(Surface(null as android.graphics.SurfaceTexture?));waitFor{players.size==1}
   Thread.sleep(2600)
   assertTrue(errors.isEmpty());assertEquals(0,players[0].hungs);assertTrue(session.command("{\"type\":\"status\"}"))
  }finally{session.close()}
 }
 // One drain that tries decoders one after another for longer than the limit, each step marked: not a hang.
 @Test fun aLongCodecCallWhoseStepsAreMarkedNeverEndsTheStream() {
  val wire=Wire();val players=CopyOnWriteArrayList<Player>();val errors=CopyOnWriteArrayList<String?>()
  val listener=object:MygsReceiverSession.Listener {
   override fun onControl(generation:Long,json:String){}
   override fun onFeedback(generation:Long,json:String){}
   override fun onError(generation:Long,message:String){}
   override fun onError(generation:Long,message:String,reason:String?){errors.add(reason)}
  }
  lateinit var self:Player
  val session=MygsReceiverSession("127.0.0.1:48200",byteArrayOf(1),listener,Executor{it.run()},false,wire,{Player(draining={repeat(4){Thread.sleep(800);self.mark()}}).also{self=it;players.add(it)}},null)
  try{
   session.setSurface(Surface(null as android.graphics.SurfaceTexture?));waitFor{players.size==1}
   Thread.sleep(3600)
   assertTrue(errors.isEmpty());assertEquals(0,players[0].hungs);assertTrue(session.command("{\"type\":\"status\"}"))
  }finally{session.close()}
 }
 // The player screen's own detach comes while the stream's teardown already detached: it must still wait for the decoder.
 @Test fun aSecondDetachWaitsForTheDecoderToLetGoOfTheSurface() {
  val wire=Wire();val players=CopyOnWriteArrayList<Player>();val entered=CountDownLatch(1);val release=CountDownLatch(1)
  val session=MygsReceiverSession("127.0.0.1:48200",byteArrayOf(1),Listener(),Executor{it.run()},false,wire,{Player(closing={entered.countDown();release.await(3,TimeUnit.SECONDS)}).also{players.add(it)}},null)
  val callers=Executors.newFixedThreadPool(2)
  try{
   session.setSurface(Surface(null as android.graphics.SurfaceTexture?));waitFor{players.size==1}
   val first=callers.submit{session.setSurface(null)};assertTrue(entered.await(3,TimeUnit.SECONDS))
   val second=callers.submit{session.setSurface(null)}
   Thread.sleep(100);assertFalse("A detach returned while the decoder still held the Surface",second.isDone)
   release.countDown();first.get(3,TimeUnit.SECONDS);second.get(3,TimeUnit.SECONDS);assertEquals(1,players[0].closed)
  }finally{release.countDown();callers.shutdownNow();session.close()}
 }
}
