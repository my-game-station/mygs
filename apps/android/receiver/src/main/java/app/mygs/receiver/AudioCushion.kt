package app.mygs.receiver

/**
 * Live-audio jitter cushion, the Android port of mss-player's live_audio method:
 * audio plays as it arrives, and only the queued level (frames written but not yet
 * played) is controlled. An underrun sizes the target to the stall just seen, at most once
 * per 500 ms, also at stream start. A long clean run
 * lowers it again, but never back below a level whose lowering ran the track dry: that level
 * is what this link needs and stays for the stream. A
 * stall-then-burst overflow is cut once, back to target, by dropping whole incoming
 * packets. Nothing is flushed on timestamp gaps.
 *
 * ponytail: no resampling ratio control (live_audio holds the level with +-0.2%
 * rate). Clock drift between host and phone is absorbed by the trim and underrun
 * paths instead, which costs one short cut every few minutes. Upgrade path:
 * AudioTrack.setPlaybackRate once its effect on the low-latency (fast) track is
 * measured on the device.
 */
class AudioCushion(private val baseFrames:Int=960,private val maxFrames:Int=3840) {
 var targetFrames=baseFrames;private set
 var trimmedFrames=0L;private set
 var raises=0L;private set
 /** The lowest target a clean run may return to; rises when lowering caused an underrun. */
 var floorFrames=baseFrames;private set
 private var lowered=false
 private var started=false;private var trimming=false
 private var lastUnderruns=-1;private var lastPushNs=0L
 private var lastUnderrunNs=0L;private var lastLoweredNs=0L
 private var lastRaiseNs=0L
 private var windowStartNs=0L

 init {require(baseFrames in 1..maxFrames)}

 /** Returns false when the packet must be dropped (overflow trim). */
 fun admit(nowNs:Long,queuedFrames:Int,underruns:Int):Boolean {
  val gapNs=if(lastPushNs==0L)0L else nowNs-lastPushNs
  lastPushNs=nowNs
  if(windowStartNs==0L){windowStartNs=nowNs;lastUnderrunNs=nowNs;lastLoweredNs=nowNs}
  val ranDry=started&&lastUnderruns>=0&&underruns>lastUnderruns
  if(ranDry&&lastRaiseNs!=0L&&nowNs-lastRaiseNs<RAISE_EVERY_NS){lastUnderrunNs=nowNs}
  else if(ranDry){
   // The track ran dry: arrival jitter exceeded the cushion. Size it to the stall.
   val stall=((gapNs/1_000_000L).toInt()+STEP_MS)*FRAMES_PER_MS
   // A gap longer than the largest cushion is an outage (loading), not jitter.
   if(stall<=maxFrames){
    targetFrames=maxOf(targetFrames+STEP_MS*FRAMES_PER_MS,stall).coerceAtMost(maxFrames);raises++;lastRaiseNs=nowNs
    // The TV lowered 50 ms to 34, ran dry, raised 5 ms and lowered again, every 40 s.
    if(lowered){floorFrames=targetFrames;lowered=false}
   }
   lastUnderrunNs=nowNs
  }
  lastUnderruns=underruns
  if(nowNs-windowStartNs>=WINDOW_NS){
   windowStartNs=nowNs
   // A clean run lowers the target whatever the queue's low point: on the phone the old
   // "low point above half the target" rule never passed, so a raise stayed for the stream.
   if(nowNs-lastUnderrunNs>CLEAN_RUN_NS&&nowNs-lastLoweredNs>LOWER_EVERY_NS&&targetFrames>floorFrames){
    targetFrames-=FRAMES_PER_MS;lastLoweredNs=nowNs;lowered=true
   }
  }
  if(started&&queuedFrames>targetFrames+maxOf(20*FRAMES_PER_MS,targetFrames))trimming=true
  if(trimming){
   if(queuedFrames>targetFrames+5*FRAMES_PER_MS)return false
   trimming=false
  }
  if(!started&&queuedFrames>=targetFrames)started=true
  return true
 }
 fun dropped(frames:Int){trimmedFrames+=frames}
 fun reset(){lastRaiseNs=0;targetFrames=baseFrames;floorFrames=baseFrames;lowered=false;started=false;trimming=false;lastUnderruns=-1;lastPushNs=0;windowStartNs=0}

 companion object {
  const val FRAMES_PER_MS=48
  private const val STEP_MS=5
  private const val WINDOW_NS=500_000_000L
  private const val CLEAN_RUN_NS=20_000_000_000L
  private const val LOWER_EVERY_NS=2_000_000_000L
  private const val RAISE_EVERY_NS=500_000_000L
 }
}
