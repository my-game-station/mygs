package app.mygs.receiver

import android.media.*
import android.media.audiofx.AudioEffect
import android.util.Log
import android.view.Surface

/**
 * Attachment-local live playback, the same method as mss-player's Linux live path:
 * video is presented as soon as it is decoded, and audio plays as it arrives through
 * an adaptive cushion. Audio is not used as a master clock, so neither stream waits
 * for the other.
 */
class Playback(private val surface:Surface,private val markerProbe:Boolean=false,profile:LatencyProfile=LatencyProfile.BALANCED):ReceiverPlayback {
 private var decoder:MediaCodec?=null
 /** The session's [ReceiverPlayback.watchCodec] mark; only the worker calls it. */
 private var mark:()->Unit={}
 private var stream=VideoStream("h264",1280,720,30,false)
 // Audio state below is the mss-audio thread's ([lane]) after the constructor; the worker posts to it.
 @Volatile private var sound=AudioStream()
 /** Read once: a change applies from the next stream. */
 private val effects=AudioEffects.context
 @Volatile private var audio:AudioTrack=buildTrack(sound)
 @Volatile private var pcm=PcmQueue(maxBytes=sound.queueBytes(CAPACITY_FRAMES),maxAgeMs=100,frameBytes=sound.frameBytes)
 private val cushion=AudioCushion(profile.baseFrames,profile.maxFrames)
 private val videoBuffers=VideoBufferPool()
 private val videoInput=VideoInputQueue(release=videoBuffers::release)
 private val pacer=FramePacer(FramePacer.DEPTH)
 private var outputWaitUs=0L
 private var decoderFlushes=0L
 private var decoderId=0L
 private var recovery=DecoderRecovery()
 /** The codec this stream already asked the host to step down from, so a second give-up on it ends the stream. */
 private var codecReported:String?=null
 private var codecFallbackWanted=false
 /** Video is dropped from the give-up until the host's new format arrives. */
 private var awaitingFormat=false
 override fun takeCodecFallback()=codecFallbackWanted.also{codecFallbackWanted=false}
 // Not while waiting for the host's new codec: a refusal leaves the watchdog to end the stream.
 override fun recovering()=recovery.climbing(System.nanoTime())&&!awaitingFormat
 override fun codecFallbackRefused(){
  DecoderHealth.current.crashed()
  throw StreamEnded(StreamEnded.DECODER_FAILED,"The ${stream.codec} decoder failed and the host has no other codec to try")
 }
 private var decoderName:String?=null
 /** Started for a decoder whose quirks ask for it; one per playback, closed with it. */
 private var keepAwake:DecoderKeepAwake?=null
 private var decoderSoftware=false
 /** Set by the ladder once a decoder failed: software decoders are tried first from then on. */
 private var preferSoftware=false
 private var keyframeWanted=false
 override fun takeKeyframeRequest()=keyframeWanted.also{keyframeWanted=false}
 private var spsPatchWanted=false
 override fun takeSpsPatch()=spsPatchWanted.also{spsPatchWanted=false}
 private var drops=ArrayList<DropEvent>()
 override fun takeDrops():List<DropEvent> =if(drops.isEmpty())emptyList() else drops.also{drops=ArrayList()}
 private var videoTiming=VideoTimingDiagnostics()
 private val headClock=PlaybackHeadClock()
 private val headCounter=PlaybackHeadCounter()
 private val info=MediaCodec.BufferInfo()
 @Volatile private var common=false
 /** Read by [telemetry] on the worker; written by the audio thread. */
 @Volatile private var pcmBytes=0
 @Volatile private var underrunsSeen=0
 // Frame-rendered and probe callbacks get their own thread, so a busy UI thread cannot delay them.
 private val callbackThread=lazy{android.os.HandlerThread("MygsVideoCallbacks",android.os.Process.THREAD_PRIORITY_DISPLAY).apply{start()}}
 private val probeHandler by lazy{android.os.Handler(callbackThread.value.looper)}
 private val probePending=java.util.concurrent.atomic.AtomicBoolean(false)
 private val closed=java.util.concurrent.atomic.AtomicBoolean(false)
 private val probeBitmap=android.graphics.Bitmap.createBitmap(16,16,android.graphics.Bitmap.Config.ARGB_8888)
 private val clockGeneration=java.util.concurrent.atomic.AtomicLong(0)
 private var audioResetNs=0L
 private var white=false
 private var tone=false
 private data class AudioMarker(val sourcePtsNs:Long,val frame:Long)
 private val audioMarkers=java.util.ArrayDeque<AudioMarker>()
 private var presentedFrames=0L
 private val renderTimingLock=Any()
 private var lastRenderNs=0L
 private var freezes=0L
 private var lastFreezeMs=0L
 private val frameTimes=FrameTimeWindow()
 private fun recordPresentation(renderNs:Long)=synchronized(renderTimingLock){
  frameTimes.add(renderNs)
  val gap=renderNs-lastRenderNs
  if(lastRenderNs>0&&gap>=250_000_000L){
   freezes++
   lastFreezeMs=gap/1_000_000
  }
  lastRenderNs=maxOf(lastRenderNs,renderNs)
  presentedFrames++
 }
 private var presented=0L;private var lowLatency="off"
 private var staleFrames=0L;private var lastStale=0L;private var lastInputUnavailable=0L;private var lastSheds=0L
 private var acceptedAudio=0L
 private val diagnostics=DiagnosticWindow()
 private var lastUnderruns=0;private var lastDroppedPcm=0L;private var lastTrimmed=0L
 private var trackFramesWritten=0L
 private val audioPollLevel=AudioPollLevel()
 private var audioOriginPts:Long?=null
 /** Capacity covers the largest cushion; the effective buffer size is the current target. A bitstream is a direct track at the platform's size. */
 private fun buildTrack(sound:AudioStream):AudioTrack {
  val format=AudioFormat.Builder().setEncoding(sound.encoding).setSampleRate(48000).setChannelMask(sound.channelMask).build()
  val minimum=AudioTrack.getMinBufferSize(48000,sound.channelMask,sound.encoding)
  val builder=AudioTrack.Builder().setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_GAME).setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build()).setAudioFormat(format).setBufferSizeInBytes(maxOf(sound.queueBytes(CAPACITY_FRAMES),minimum)).setTransferMode(AudioTrack.MODE_STREAM)
  if(!sound.bitstream)builder.setPerformanceMode(if(effects!=null)AudioTrack.PERFORMANCE_MODE_NONE else AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
  return builder.build().also{t->effects?.let{AudioEffects.session(it,t.audioSessionId,true)}}
 }
 init {
  applyAudioTarget()
  Log.i("MygsPlayback","audio_buffer targetFrames=${cushion.targetFrames} bufferFrames=${audio.bufferSizeInFrames} capacityFrames=${audio.bufferCapacityInFrames} performanceMode=${audio.performanceMode}")
  audio.play()
 }
 /** Surround or a Dolby bitstream needs its own track; the same layout keeps the playing one. */
 override fun configureAudio(audio:AudioStream)=lane.post{
  if(audio==sound)return@post
  // Built first: an output that refuses the format throws here and the stream ends with that reason, from the worker's next drain.
  val next=buildTrack(audio)
  sound=audio
  pcm=PcmQueue(maxBytes=audio.queueBytes(CAPACITY_FRAMES),maxAgeMs=100,frameBytes=audio.frameBytes)
  swapTrack(next)
  Log.i("MygsPlayback","audio_output channels=${audio.channels} codec=${audio.codec} bufferFrames=${next.bufferSizeInFrames} performanceMode=${next.performanceMode}")
 }
 /** Puts [next] in place of the playing track; the old one may already be dead. */
 private fun swapTrack(next:AudioTrack){
  val old=audio;audio=next
  runCatching{old.pause();old.flush();effects?.let{AudioEffects.session(it,old.audioSessionId,false)}}.onFailure{Log.w("MygsPlayback","Old audio track did not stop: ${it.message}")}
  old.release()
  appliedTarget=0;lastUnderruns=0;resetAudio();if(muted)next.setVolume(0f)
 }
 private var trackRebuiltNs:Long?=null
 private var appliedTarget=0
 private fun applyAudioTarget(){if(!sound.bitstream&&cushion.targetFrames!=appliedTarget){appliedTarget=cushion.targetFrames;if(audio.setBufferSizeInFrames(appliedTarget)<=0)Log.w("MygsPlayback","Audio buffer tuning unavailable; retaining platform buffer")}}
 override fun configureClock(isCommon:Boolean){
  common=isCommon
  // A new attachment: both streams start again.
  resetMedia();lane.post{pcm.clear();tone=false;resetAudio()}
  Log.i("MygsPlayback","Live playback: one frame per refresh while refresh times arrive, else the newest decoded frame, adaptive audio cushion common=$common")
 }
 private var muted=false
 override fun setMuted(value:Boolean)=lane.post{muted=value;audio.setVolume(if(value)0f else 1f)}
 /** The last one-second window of [videoTiming], kept for [telemetry]: the window is read once, by the log line. */
 @Volatile private var decodeUs:Long?=null
 @Volatile private var receiveToPresentUs:Long?=null
 /** Refreshed once a second with the diagnostics: sorting the window on every worker loop cost garbage and time. */
 @Volatile private var lowFps:Double?=null
 @Volatile private var worstFrameMs:Double?=null
 override fun telemetry()=reading(true)
 override fun finalTelemetry()=reading(false)
 private fun reading(live:Boolean)=synchronized(renderTimingLock){
  val gap=System.nanoTime()-lastRenderNs
  // The final reading is taken while the stream winds down: that gap is not a freeze.
  val stalled=live&&!closed.get()&&lastRenderNs>0&&gap>=250_000_000L
  ReceiverTelemetry(presentedFrames,videoInput.dropped,null,pcmBytes.toLong()+videoInput.queuedBytes,
   underrunsSeen.toLong(),videoInput.discontinuities,videoInput.inputUnavailable,videoInput.gated,null,
   decodeUs=decodeUs,receiveToPresentUs=receiveToPresentUs,decodedFrames=presented+staleFrames,
   freezes=freezes+if(stalled)1 else 0,lastFreezeMs=if(stalled)gap/1_000_000 else lastFreezeMs,
   rendererDroppedFrames=staleFrames,lowFps=lowFps,worstFrameMs=worstFrameMs,decoder=decoderName,decoderSoftware=decoderSoftware)
 }
 private fun resetAudio(){
  cushion.reset();applyAudioTarget();audioMarkers.clear();headClock.reset();headCounter.reset();audioPollLevel.reset()
  audioResetNs=System.nanoTime();audio.pause();audio.flush();audio.play();audioOriginPts=null;trackFramesWritten=0
 }
 /** The video side only: a format switch leaves the audio and its learned cushion playing. */
 private fun resetMedia(){
  clockGeneration.incrementAndGet()
  // release() alone: stop() throws on a decoder that failed.
  decoder?.let{runCatching{it.release()}};decoder=null;recovery.flushed()
  synchronized(renderTimingLock){frameTimes.clear()};lowFps=null;worstFrameMs=null;videoInput.reset();videoTiming=VideoTimingDiagnostics();decodeUs=null;receiveToPresentUs=null
  white=false
 }
 override fun configureVideo(video:VideoStream){
  if(video.fps>0)pacer.frameNs=1_000_000_000L/video.fps
  if(video!=stream){
   resetMedia()
   awaitingFormat=false
   // A new codec starts its own decoder ladder.
   if(video.codec!=stream.codec){recovery=DecoderRecovery();preferSoftware=false}
   videoInput.codec=video.codec
   stream=video
  }
 }
 private fun videoFormat(vendorKeys:Map<String,Int>?,quirks:DecoderTuning.Quirks=DecoderTuning.Quirks(),operatingRate:Boolean=false):MediaFormat {
  val format=MediaFormat.createVideoFormat(stream.mime,stream.width,stream.height)
  format.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE,if(stream.width*stream.height>1920*1080)8*1024*1024 else 4*1024*1024);format.setInteger(MediaFormat.KEY_FRAME_RATE,stream.fps)
  // The maximum size keys turn on adaptive playback, which some decoders handle with added delay.
  if(!quirks.noAdaptivePlayback){format.setInteger(MediaFormat.KEY_MAX_WIDTH,stream.width);format.setInteger(MediaFormat.KEY_MAX_HEIGHT,stream.height)}
  if(stream.hdr){
   format.setInteger(MediaFormat.KEY_PROFILE,if(stream.codec=="av1")MediaCodecInfo.CodecProfileLevel.AV1ProfileMain10HDR10 else MediaCodecInfo.CodecProfileLevel.HEVCProfileMain10HDR10)
   format.setInteger(MediaFormat.KEY_COLOR_STANDARD,MediaFormat.COLOR_STANDARD_BT2020)
   format.setInteger(MediaFormat.KEY_COLOR_TRANSFER,MediaFormat.COLOR_TRANSFER_ST2084)
   format.setInteger(MediaFormat.KEY_COLOR_RANGE,MediaFormat.COLOR_RANGE_LIMITED)
   stream.hdrStatic?.let{format.setByteBuffer(MediaFormat.KEY_HDR_STATIC_INFO,it.descriptor())}
  } else {
   // Say what the host already sends (BT.709, limited unless it signalled full range); nothing is converted.
   if(stream.tenBit)format.setInteger(MediaFormat.KEY_PROFILE,if(stream.codec=="av1")MediaCodecInfo.CodecProfileLevel.AV1ProfileMain10 else MediaCodecInfo.CodecProfileLevel.HEVCProfileMain10)
   format.setInteger(MediaFormat.KEY_COLOR_STANDARD,MediaFormat.COLOR_STANDARD_BT709)
   format.setInteger(MediaFormat.KEY_COLOR_RANGE,if(stream.fullRange)MediaFormat.COLOR_RANGE_FULL else MediaFormat.COLOR_RANGE_LIMITED)
  }
  if(vendorKeys==null)return format
  format.setInteger(MediaFormat.KEY_PRIORITY,0)
  if(android.os.Build.VERSION.SDK_INT>=30)format.setInteger(MediaFormat.KEY_LOW_LATENCY,1)
  // Decoder operating rate: run the decoder as fast as it can rather than at the frame rate.
  if(operatingRate)format.setInteger(MediaFormat.KEY_OPERATING_RATE,Short.MAX_VALUE.toInt())
  for((key,value) in vendorKeys)format.setInteger(key,value)
  return format
 }
 private fun decoder():MediaCodec {
  decoder?.let{return it}
  val format=videoFormat(null)
  mark()
  val list=MediaCodecList(MediaCodecList.REGULAR_CODECS)
  val software=list.codecInfos.filter{!it.isEncoder&&!PlayingDisplay.hardware(it)&&it.supportedTypes.any{t->t.equals(stream.mime,true)}}.map{it.name}
  // A known-bad decoder is skipped while another one is left to try.
  val names=DecoderRecovery.order(chosenDecoder(),software,preferSoftware).let{all->all.filterNot{DecoderTuning.quirks(it).knownBad}.ifEmpty{all}}
  val wanted="${stream.codec}${if(stream.hdr)" HDR10" else ""} ${stream.width}x${stream.height}@${stream.fps}"
  var failure:Exception?=null
  // The platform's pick first; when it refuses the stream, a software decoder plays it instead.
  for(name in names){
   mark()
   val codec=try{MediaCodec.createByCodecName(name)}catch(e:Exception){failure=e;continue}
   try{configure(codec,name);decoderName=name;decoderSoftware=name in software;decoder=codec;return codec}
   catch(e:Exception){Log.w("MygsPlayback","Decoder $name refused $wanted: ${e.message}");failure=e;mark();runCatching{codec.release()}}
  }
  throw IllegalStateException("No decoder supports negotiated $wanted",failure)
 }
 /** Configures and starts [codec], also after a reset. */
 private fun configure(codec:MediaCodec,name:String){
  val generation=clockGeneration.get()
  val timing=videoTiming
  val diagnosticDecoderId=++decoderId
  val tuning=DecoderTuning.vendorKeys(name)
  val quirks=DecoderTuning.quirks(name)
  val rate=DecoderTuning.operatingRate(quirks,DecoderOptions.operatingRate,PlayingDisplay.systemProperty(DecoderTuning.OPERATING_RATE_PROPERTY))
  // Most to least: vendor keys, the platform keys alone, then a plain format. After a decoder crash the vendor keys are left out.
  lowLatency="off"
  val attempts=listOf("key+${tuning.label}" to tuning.values,"key" to emptyMap()).drop(if(DecoderHealth.current.plainConfig)1 else 0)
  for((label,keys) in attempts){
   mark()
   try{codec.configure(videoFormat(keys,quirks,rate),surface,null,0);lowLatency=label;break}
   catch(e:Exception){Log.w("MygsPlayback","Low-latency decoder keys $label rejected by $name: ${e.message}");mark();codec.reset()}
  }
  mark()
  if(lowLatency=="off")codec.configure(videoFormat(null,quirks),surface,null,0)
  if(quirks.spsPatch&&stream.codec=="h264")spsPatchWanted=true
  if(quirks.keepAwake&&!closed.get()&&keepAwake==null)keepAwake=DecoderKeepAwake().also{it.start()}
  val supported=android.os.Build.VERSION.SDK_INT>=30&&codec.codecInfo.getCapabilitiesForType(stream.mime).isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency)
  Log.i("MygsPlayback","decoder name=$name lowLatency=$lowLatency featureLowLatency=$supported quirks=$quirks operatingRate=${when{!rate->"off";lowLatency=="off"->"refused";else->"on"}} ${stream.codec} hdr=${stream.hdr} ${stream.width}x${stream.height}@${stream.fps}")
  codec.setOnFrameRenderedListener({_,ptsUs,renderNs->if(!closed.get()&&generation==clockGeneration.get()){recordPresentation(renderNs);timing.rendered(ptsUs,renderNs,diagnosticDecoderId);if(markerProbe)probeVideo(ptsUs*1000,renderNs,generation)}},probeHandler)
  mark()
  codec.start()
 }
 /** One rung of [DecoderRecovery] for a decoder failure; the last rung rethrows, ending the stream as before. */
 private fun recover(e:IllegalStateException){
  // A software decoder is a rung only for a stream it can play; anything else goes on to ask the host for another codec.
  val step=recovery.failed(softwareLeft=!decoderSoftware&&DecoderRecovery.softwarePlays(stream.codec,stream.width,stream.height,stream.fps))
  Log.w("MygsPlayback","Decoder $decoderName failed (${e.message}): $step")
  if(step==DecoderRecovery.Step.GIVE_UP&&codecReported!=stream.codec){
   // Ask the host for another codec once per codec; it answers with a new format or a refusal.
   codecReported=stream.codec;codecFallbackWanted=true;awaitingFormat=true
   mark();decoder?.let{runCatching{it.release()}};decoder=null;videoInput.reset()
   Log.w("MygsPlayback","Decoder gave up on ${stream.codec}: asking the host for another codec")
   return
  }
  if(step==DecoderRecovery.Step.GIVE_UP){DecoderHealth.current.crashed();throw e}
  // Every rung restarts from a key frame: the queue waits for one and the host is asked for it.
  videoInput.discontinuity();keyframeWanted=true
  val codec=decoder?:return
  fun release(){decoder=null;mark();runCatching{codec.release()}}
  when(step){
   DecoderRecovery.Step.FLUSH->{}
   DecoderRecovery.Step.RESTART->try{mark();codec.reset();configure(codec,checkNotNull(decoderName))}catch(_:Exception){release()}
   DecoderRecovery.Step.SOFTWARE->{preferSoftware=true;release()}
   else->release()
  }
 }
 private inline fun guarded(block:()->Unit){try{block()}catch(e:IllegalStateException){recover(e)}}
 /** The platform's pick for Auto; Software or Hardware takes the first decoder of that kind that plays the format, else the platform's pick. */
 private fun chosenDecoder():String?{
  mark()
  val list=MediaCodecList(MediaCodecList.REGULAR_CODECS)
  val format=videoFormat(null)
  val fallback=list.findDecoderForFormat(format)
  val choice=VideoDecoderChoice.current
  if(choice=="auto")return fallback
  val playable=list.codecInfos.filter{info->!info.isEncoder&&info.supportedTypes.any{it.equals(stream.mime,true)}&&
   runCatching{info.getCapabilitiesForType(stream.mime).isFormatSupported(format)}.getOrDefault(false)}
  val name=VideoDecoderChoice.pick(choice,playable.map{it.name to VideoDecoderChoice.isSoftware(it)},fallback)
  if(name!=fallback)Log.i("MygsPlayback","decoder choice=$choice name=$name instead of $fallback")
  else if(playable.none{VideoDecoderChoice.isSoftware(it)==(choice=="software")})Log.w("MygsPlayback","decoder choice=$choice has no ${stream.codec} decoder; using $fallback")
  return name
 }
 override fun videoDiscontinuity(metrics:String){
  videoInput.discontinuity();flushVideoIfNeeded()
  Log.i("MygsPlayback","Video discontinuity native=$metrics decoderFlushes=$decoderFlushes ${videoInput.metrics()}")
 }
 private fun flushVideoIfNeeded(){if(videoInput.takeFlush()){videoTiming.clearPending();recovery.flushed();decoder?.let{guarded{it.flush()};decoderFlushes++}}}
 override fun inputBuffer()=videoBuffers.offer()
 override fun video(packet:ByteArray){
  // Only units too big for the pooled buffers arrive as arrays.
  videoBuffers.grow(packet.size)
  video(java.nio.ByteBuffer.wrap(packet))
 }
 override fun video(unit:java.nio.ByteBuffer){
  videoBuffers.filled(unit)
  if(unit.limit()<10||awaitingFormat){videoBuffers.release(unit);return}
  val admittedNs=System.nanoTime()
  val ptsUs=unit.getLong(1)
  val before=videoInput.discontinuities
  videoInput.enqueue(unit)
  // The queue overflowed or refused the unit and now waits for a key frame; the native side passes units on and would not ask.
  if(videoInput.discontinuities!=before)keyframeWanted=true
  flushVideoIfNeeded();videoTiming.admitted(ptsUs,admittedNs)
 }
 private fun submitVideo(){
  if(awaitingFormat)return
  flushVideoIfNeeded()
  if(videoInput.queuedCount==0)return
  val codec=decoder()
  var tooBig=0
  videoInput.drain{unit->
   val index=codec.dequeueInputBuffer(0)
   if(index<0)false else{
    val buffer=requireNotNull(codec.getInputBuffer(index)){"Decoder input buffer missing"};buffer.clear()
    val size=unit.limit()-9;val ptsUs=unit.getLong(1)
    // A unit larger than the decoder's buffer is lost like a dropped frame; the flush that follows returns the slot.
    if(size>buffer.remaining()){tooBig=size;false}
    else{unit.position(9);buffer.put(unit);codec.queueInputBuffer(index,0,size,ptsUs,0);recovery.input(System.nanoTime());true}
   }
  }
  if(tooBig>0){Log.w("MygsPlayback","Access unit of $tooBig bytes is larger than the decoder input buffer; waiting for a key frame");videoInput.discontinuity();keyframeWanted=true;flushVideoIfNeeded()}
 }
 private fun probeVideo(ptsNs:Long,renderNs:Long,generation:Long){
  if(!common||closed.get()||generation!=clockGeneration.get()||!probePending.compareAndSet(false,true))return
  try{android.view.PixelCopy.request(surface,probeBitmap,{result->try{if(result==android.view.PixelCopy.SUCCESS&&!closed.get()&&generation==clockGeneration.get()){val pixel=probeBitmap.getPixel(8,8);val level=(android.graphics.Color.red(pixel)+android.graphics.Color.green(pixel)+android.graphics.Color.blue(pixel))/3;val active=level>160;if(active&&!white)Log.i("MygsMarker","video sourcePtsNs=$ptsNs presentedNs=$renderNs sampledNs=${System.nanoTime()}");white=active}}finally{probePending.set(false)}},probeHandler)}catch(_:IllegalArgumentException){probePending.set(false)}
 }
 private fun probeAudio(data:ByteArray,offset:Int,size:Int,pts:Long?,frame:Long){
  if(!markerProbe||!common||pts==null)return
  var sum=0.0;var count=0;var i=offset
  while(i+1<offset+size){val sample=((data[i].toInt()and 255)or(data[i+1].toInt()shl 8)).toShort().toInt();sum+=sample.toDouble()*sample;count++;i+=2}
  val active=count>0&&kotlin.math.sqrt(sum/count)>1000
  if(active&&!tone){if(audioMarkers.size>=16)audioMarkers.removeFirst();audioMarkers.addLast(AudioMarker(pts,frame))};tone=active
 }
 private fun reportAudioMarkers(){
  if(!markerProbe||audioMarkers.isEmpty())return
  val position=audioPosition(System.nanoTime())?:return
  while(audioMarkers.isNotEmpty()&&audioMarkers.first.frame<=position.frames){val marker=audioMarkers.removeFirst();val played=position.localNs+MediaTimes.signedFramesToNs(marker.frame-position.frames);Log.i("MygsMarker","audio sourcePtsNs=${marker.sourcePtsNs} presentedNs=$played")}
 }
 private fun audioPosition(now:Long):SharedMediaClock.AudioPosition? {
  val origin=audioOriginPts?:return null
  if(trackFramesWritten==0L)return null
  val head=headCounter.sample(audio.playbackHeadPosition)
  val timestamp=AudioTimestamp()
  if(audio.getTimestamp(timestamp)){val frames=headCounter.timestamp(timestamp.framePosition,head);if(frames!=null&&frames in 0..trackFramesWritten&&timestamp.nanoTime>=audioResetNs&&kotlin.math.abs(now-timestamp.nanoTime)<1_000_000_000L)return SharedMediaClock.AudioPosition(origin,frames,timestamp.nanoTime)}
  return headClock.position(origin,head,trackFramesWritten,now)
 }
 private fun trackQueuedFrames()=(trackFramesWritten-headCounter.sample(audio.playbackHeadPosition)).coerceIn(0,Int.MAX_VALUE.toLong()).toInt()
 private fun reportDiagnostics(){
  val now=System.nanoTime()
  if(diagnostics.sample(now)==null)return
  val timing=videoTiming.snapshot();drops+=timing.drops
  decodeUs=timing.decoded.meanUs();receiveToPresentUs=timing.presented.meanUs()
  synchronized(renderTimingLock){lowFps=frameTimes.lowFps();worstFrameMs=frameTimes.worstMs()}
  fun metric(value:VideoTimingDiagnostics.Metric)="${value.count}:${value.meanNs/1000}:${value.maxNs/1000}"
  Log.i("MygsPlayback","video_timing units=count:meanUs:maxUs ingressToOutput=${metric(timing.decoded)} ingressToRendered=${metric(timing.presented)} outputToRendered=${metric(timing.surface)} pending=${timing.pending} evicted=${timing.evicted} cleared=${timing.cleared} unmatched=${timing.unmatched} untrackedOutputs=${timing.untrackedOutputs} callbackOverflow=${timing.callbackOverflow} lowLatency=$lowLatency stale=${staleFrames-lastStale} superseded=${timing.superseded} decodeQueue=${timing.decoding}/${timing.maxDecoding} inputUnavailable=${videoInput.inputUnavailable-lastInputUnavailable} paceTarget=${pacer.target} paceDepth=${pacer.waiting} paceRaises=${pacer.raises} paceShed=${pacer.sheds-lastSheds}")
  lastStale=staleFrames;lastInputUnavailable=videoInput.inputUnavailable;lastSheds=pacer.sheds
 }
 private val audioDiagnostics=DiagnosticWindow()
 /** On the audio thread, once a second; [handoffDrops] are packets the worker could not hand over. */
 private fun reportAudioDiagnostics(handoffDrops:Long){
  if(audioDiagnostics.sample(System.nanoTime())==null)return
  val underruns=audio.underrunCount
  Log.i("MygsPlayback","audio_diag underruns=$underruns underrunDelta=${(underruns-lastUnderruns).coerceAtLeast(0)} targetMs=${cushion.targetFrames/AudioCushion.FRAMES_PER_MS} floorMs=${cushion.floorFrames/AudioCushion.FRAMES_PER_MS} raises=${cushion.raises} queuedTrackMs=${trackQueuedFrames()/AudioCushion.FRAMES_PER_MS} bufferFrames=${audio.bufferSizeInFrames} pcmBytes=${pcm.queuedBytes} pcmDropDelta=${pcm.droppedBytes-lastDroppedPcm} trimmedDelta=${cushion.trimmedFrames-lastTrimmed} writeErrors=${pcm.writeErrors} acceptedBytes=$acceptedAudio handoffDrops=$handoffDrops common=$common")
  lastUnderruns=underruns;lastDroppedPcm=pcm.droppedBytes;lastTrimmed=cushion.trimmedFrames
 }
 private fun nextOutput(decoder:MediaCodec):DecoderTuning.Output? {
  while(true){val out=decoder.dequeueOutputBuffer(info,outputWaitUs);outputWaitUs=0
   if(out>=0)return DecoderTuning.Output(out,info.presentationTimeUs,System.nanoTime())
   if(out!=MediaCodec.INFO_OUTPUT_FORMAT_CHANGED)return null
  }
 }
 private fun show(decoder:MediaCodec,out:DecoderTuning.Output,atNs:Long){
  videoTiming.output(out.ptsUs,out.readyNs,atNs,null,decoderId)
  decoder.releaseOutputBuffer(out.index,atNs);presented++;recovery.output()
  if(presented%600L==0L)Log.i("MygsPlayback","Video presented frames=$presented stale=$staleFrames ${stream.width}x${stream.height} decoderFlushes=$decoderFlushes ${videoInput.metrics()}")
 }
 /** Returns whether it spent the idle wait itself, blocked on the decoder's output. */
 override fun drain(waitUs:Long):Boolean {
  // A failure on the audio thread ends the stream here, as it did when audio was written on the worker.
  lane.check()
  reportDiagnostics()
  guarded{submitVideo()}
  val decoder=decoder?:return false
  if(recovery.stalled(System.nanoTime())){recover(IllegalStateException("no decoded output for 5 s"));return false}
  outputWaitUs=waitUs
  guarded{drainVideo(decoder)}
  return true
 }
 private fun drainVideo(decoder:MediaCodec){
  // Paced: every decoded frame gets a refresh of its own. Without refresh times (Frame pacing
  // off, or the UI stalled) the newest frame is shown as before.
  if(pacer.live(System.nanoTime(),VsyncFeed.lastNs,VsyncFeed.periodNs)){
   // A refresh that is already open is "now", exactly as the newest-frame path stamps it.
   while(true){val out=nextOutput(decoder)?:break;show(decoder,out,maxOf(out.readyNs,pacer.slot(out.readyNs,VsyncFeed.lastNs,VsyncFeed.periodNs)?:0))}
  }else staleFrames+=DecoderTuning.presentNewest(
   next={nextOutput(decoder)},
   drop={videoTiming.output(it.ptsUs,it.readyNs,null,null,decoderId);decoder.releaseOutputBuffer(it.index,false);recovery.output()},
   // Stamped "now": the compositor shows it at the next refresh and, if a newer frame reaches
   // it within the same refresh, shows that one instead. The stream's own timestamp is not on
   // this device's clock, so the compositor would queue every frame behind the last.
   show={show(decoder,it,System.nanoTime())})
 }
 private fun drainAudio()=pcm.drainTimed(System.nanoTime()/1_000_000L,writeAudio)
 // Held in fields: a lambda that reads this playback is a new object on every call, and the worker drains on every loop.
 private val writeAudio={data:ByteArray,offset:Int,size:Int,pts:Long?->
  val count=audio.write(data,offset,size,AudioTrack.WRITE_NON_BLOCKING)
  if(count==AudioTrack.ERROR_DEAD_OBJECT){
   // The platform does not restore a direct track (a bitstream, some multichannel outputs) after an HDMI re-handshake: build a new one, at most once a second.
   val now=System.nanoTime()
   if(trackRebuiltNs?.let{now-it<1_000_000_000L}!=true){trackRebuiltNs=now;Log.w("MygsPlayback","Audio track died; rebuilding it")
    // The output may still be away mid re-handshake and refuse the format: keep the dead track and try again in a second.
    runCatching{buildTrack(sound)}.onSuccess(::swapTrack).onFailure{Log.w("MygsPlayback","Audio track rebuild refused, retrying: ${it.message}")}}
   0
  }else{
   if(count>0){
    val unit=sound.frameBytes
    require(count%unit==0){"Audio output returned an incomplete frame"}
    val frames=count/unit
    if(audioOriginPts==null&&pts!=null)audioOriginPts=pts
    if(!sound.bitstream){
     audioPollLevel.written(frames){System.nanoTime()}
     if(sound.channels==2)probeAudio(data,offset,count,pts,trackFramesWritten)
    }
    trackFramesWritten+=frames;acceptedAudio+=count
   }
   count
  }
 }
 private fun pushAudio(packet:ByteArray,offset:Int,pts:Long?,borrowed:Boolean)=lane.offer(packet,offset,pts,System.nanoTime(),borrowed)
 /** On the audio thread: the cushion admits or trims the packet by its arrival time [now], then it waits in [pcm]. */
 private fun admitAudio(packet:ByteArray,offset:Int,pts:Long?,now:Long){
  val unit=sound.frameBytes
  require((packet.size-offset)%unit==0){"Audio packet is not whole frames"}
  // shortcut: a bitstream skips the cushion (its track counts no PCM frames here); the queue's size and age limits bound it. Measure on a TV before tuning.
  if(!sound.bitstream){
   val queued=trackQueuedFrames()+pcm.queuedBytes/unit
   val admit=cushion.admit(now,queued,audio.underrunCount)
   applyAudioTarget()
   if(!admit){cushion.dropped((packet.size-offset)/unit);return}
  }
  pcm.enqueue(packet,now/1_000_000L,pts,start=offset)
 }
 private fun packetPts(packet:ByteArray):Long {
  var value=0L
  for(index in 1..8)value=(value shl 8) or (packet[index].toLong() and 255L)
  return value
 }
 override fun audio(packet:ByteArray){
  if(packet.size>1&&(packet.size-1)%sound.frameBytes==0)pushAudio(packet,1,null,false)
 }
 override fun audioTimed(packet:ByteArray){
  require(packet.size>9)
  pushAudio(packet,9,packetPts(packet),false)
 }
 override fun audioBorrowed(packet:ByteArray,timed:Boolean){
  if(timed)pushAudio(packet,9,packetPts(packet),true)else pushAudio(packet,1,null,true)
 }
 override fun takeAudio(source:(Long,Long)->ByteArray?):Boolean{lane.source={wait->source(wait,queuedNs())};return true}
 /** On the audio thread: audio written or waiting and not played yet; -1 for a bitstream, which counts no PCM frames. */
 private fun queuedNs():Long {
  if(sound.bitstream)return -1L
  return audioPollLevel.queuedNs(System.nanoTime(),pcm.queuedBytes/sound.frameBytes){trackQueuedFrames()}
 }
 /** On the audio thread: an event the lane took from the transport itself, checked as [audio] and [audioTimed] check theirs. */
 private fun admitEvent(packet:ByteArray,now:Long){
  when(packet[0].toInt()){
   2->if(packet.size>1&&(packet.size-1)%sound.frameBytes==0)admitAudio(packet,1,null,now)
   3->{require(packet.size>9);admitAudio(packet,9,packetPts(packet),now)}
  }
 }
 /** Set from the session's watcher thread. A hang counts once against the next stream, as a crash: it starts without the vendor keys. */
 @Volatile private var hung=false
 override fun watchCodec(mark:()->Unit){this.mark=mark}
 override fun hung(){
  if(!hung){hung=true;DecoderHealth.current.crashed()}
  // The stuck worker may never reach close: the audio thread and its track are released now. The decoder stays the worker's.
  runCatching{lane.close()}
 }
 override fun close(){
  if(!closed.compareAndSet(false,true))return
  // Recreating or replacing the decoder counts against the next stream; a long clean one clears the count.
  val worst=recovery.worst
  if(!hung)when{
   worst!=null&&worst>=DecoderRecovery.Step.RECREATE&&worst!=DecoderRecovery.Step.GIVE_UP->DecoderHealth.current.crashed()
   worst==null&&presented+staleFrames>=HEALTHY_FRAMES->DecoderHealth.current.healthy()
  }
  // Nothing here may throw: the worker closes from its finally block, and stop() throws on a decoder that failed.
  mark();decoder?.let{runCatching{it.release()}};decoder=null
  runCatching{keepAwake?.close()};keepAwake=null
  // The audio thread releases the track as it stops; its wait is not a codec call, so it gets a window of its own.
  mark();lane.close()
  if(callbackThread.isInitialized())callbackThread.value.quitSafely()
  Log.i("MygsPlayback","Audio closed: targetMs=${cushion.targetFrames/AudioCushion.FRAMES_PER_MS} floorMs=${cushion.floorFrames/AudioCushion.FRAMES_PER_MS} raises=${cushion.raises} trimmed=${cushion.trimmedFrames} frames dropped=${pcm.droppedBytes} bytes writeErrors=${pcm.writeErrors} handoffDrops=${lane.dropped} decoderFlushes=$decoderFlushes ${videoInput.metrics()}")
 }
 /** Declared last: its thread starts here and uses the audio state above. */
 private val lane=AudioLane(object:AudioLane.Sink{
  override fun packet(data:ByteArray,offset:Int,ptsNs:Long?,arrivalNs:Long)=admitAudio(data,offset,ptsNs,arrivalNs)
  override fun event(packet:ByteArray,arrivalNs:Long)=admitEvent(packet,arrivalNs)
  override fun pump(handoffDrops:Long):Boolean {
   drainAudio();reportAudioMarkers();reportAudioDiagnostics(handoffDrops)
   underrunsSeen=audio.underrunCount;pcmBytes=pcm.queuedBytes
   return pcmBytes>0
  }
  override fun stopped(){
   pcm.clear();pcmBytes=0
   runCatching{audio.pause();audio.flush();effects?.let{AudioEffects.session(it,audio.audioSessionId,false)}}
   runCatching{audio.release()}
  }
 })
 companion object {
  private val CAPACITY_FRAMES=LatencyProfile.CAPACITY_FRAMES
  /** About a minute at 60 fps with no decoder failure: the crash count is cleared. */
  private const val HEALTHY_FRAMES=3600L
 }
}

/** Setting `streaming.system_audio_effects`: the app's context while it is on, null keeps the low latency audio track. */
object AudioEffects {
 @Volatile var context:android.content.Context?=null
 /** Opens or closes the track's effect control session, so the system equalizer or Dolby processing applies to it. */
 internal fun session(context:android.content.Context,id:Int,open:Boolean)=runCatching{
  context.sendBroadcast(android.content.Intent(if(open)AudioEffect.ACTION_OPEN_AUDIO_EFFECT_CONTROL_SESSION else AudioEffect.ACTION_CLOSE_AUDIO_EFFECT_CONTROL_SESSION)
   .putExtra(AudioEffect.EXTRA_AUDIO_SESSION,id).putExtra(AudioEffect.EXTRA_PACKAGE_NAME,context.packageName).putExtra(AudioEffect.EXTRA_CONTENT_TYPE,AudioEffect.CONTENT_TYPE_GAME))
 }.onFailure{Log.w("MygsPlayback","Audio effect session refused: ${it.message}")}
}

/** Setting `streaming.video_decoder` on Android: "auto", "software" or "hardware", set by the client settings. */
object VideoDecoderChoice {
 // shortcut: a process-wide value read when a decoder is created; pass it through the session if a second setting needs the same path.
 @Volatile var current="auto"
 fun isSoftware(info:MediaCodecInfo)=if(android.os.Build.VERSION.SDK_INT>=29)info.isSoftwareOnly else isSoftwareName(info.name)
 fun isSoftwareName(name:String)=name.startsWith("OMX.google.",true)||name.startsWith("c2.android.",true)
 /** The first decoder (name to software) of the chosen kind, in platform order; else [fallback]. */
 fun pick(choice:String,decoders:List<Pair<String,Boolean>>,fallback:String?):String?=when(choice){
  "software"->decoders.firstOrNull{it.second}?.first?:fallback
  "hardware"->decoders.firstOrNull{!it.second}?.first?:fallback
  else->fallback
 }
}
