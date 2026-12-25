package app.mygs.receiver

/** Screen refresh times from the UI thread's Choreographer, read by the receiver worker. Two
 * volatile longs and no lock: a reader that sees a new period with the old time is still right. */
object VsyncFeed {
 @Volatile var periodNs=0L;private set
 @Volatile var lastNs=0L;private set
 /** frameNs is Choreographer's frame time, on System.nanoTime(). */
 fun tick(frameNs:Long,periodNs:Long){this.periodNs=periodNs;lastNs=frameNs}
 fun stop(){periodNs=0}
}

/** One decoded frame per screen refresh. Each frame gets the release time of a refresh of its own;
 * up to [depth] frames may wait ahead of the screen, and past that the newest frame takes the last
 * waiting frame's refresh, so the surface replaces that one. The queue settles at [target] waiting
 * frames, as [AudioCushion] settles its level: 1 to start, [depth] once jitter ran the queue dry,
 * back to 1 after a clean run. Receiver-worker confined. */
internal class FramePacer(private val depth:Int) {
 private var last=Long.MIN_VALUE
 /** Waiting frames the queue settles at; more than this for [SHED_NS] drops one waiting frame. */
 var target=minOf(1,depth);private set
 /** Refreshes the last paced frame waits behind the open one. */
 var waiting=0;private set
 var raises=0L;private set
 var sheds=0L;private set
 /** The stream's frame interval: a 30 fps stream on a 60 Hz screen leaves every other refresh empty by design. */
 var frameNs=0L
 private var cleanSinceNs=Long.MIN_VALUE
 private var aboveSinceNs=Long.MIN_VALUE
 /** False when no refresh time arrived for two refreshes: the caller then shows the newest frame as before. */
 fun live(nowNs:Long,vsyncNs:Long,periodNs:Long):Boolean {
  val live=periodNs>0&&nowNs-vsyncNs<=2*periodNs
  if(!live){last=Long.MIN_VALUE;aboveSinceNs=Long.MIN_VALUE}
  return live
 }
 /** The release time for a frame decoded at nowNs, or null when the refresh times are lost. */
 fun slot(nowNs:Long,vsyncNs:Long,periodNs:Long):Long? {
  if(!live(nowNs,vsyncNs,periodNs))return null
  // Refreshes are cut a fifth of a period after the UI's frame time, clear of the compositor's
  // own deadline. shortcut: the offset is a guess, measure it on the TV and the phone.
  val base=vsyncNs+periodNs/5
  val current=base+Math.floorDiv(nowNs-base,periodNs)*periodNs
  // Half a period of tolerance: the feed's times jitter, so equal refreshes differ slightly.
  val half=periodNs/2
  val limit=current+depth*periodNs
  if(cleanSinceNs==Long.MIN_VALUE)cleanSinceNs=nowNs
  val previous=last
  last=when{
   last<current-half->current
   last+periodNs>limit+half->minOf(last,limit)
   // Above target for a second: this frame replaces the waiting one, a frame less of delay.
   aboveSinceNs!=Long.MIN_VALUE&&nowNs-aboveSinceNs>=SHED_NS->{sheds++;aboveSinceNs=Long.MIN_VALUE;last}
   else->last+periodNs
  }
  if(previous!=Long.MIN_VALUE){
   // A refresh went without the frame the stream's cadence promised: jitter emptied the queue. A gap
   // past OUTAGE_NS is a pause in the stream, not jitter.
   val cadence=maxOf(1L,(frameNs-periodNs/10+periodNs-1)/periodNs)
   val gap=last-previous
   if(gap>cadence*periodNs+half&&gap<=OUTAGE_NS){cleanSinceNs=nowNs;if(target<depth){target++;raises++}}
   else if(target>1&&nowNs-cleanSinceNs>=CLEAN_NS){target--;cleanSinceNs=nowNs}
  }
  waiting=Math.floorDiv(last-current+half,periodNs).toInt()
  if(waiting<=target)aboveSinceNs=Long.MIN_VALUE else if(aboveSinceNs==Long.MIN_VALUE)aboveSinceNs=nowNs
  return last
 }
 companion object {
  /** Frames that may wait. Measured on an Android TV: showing the newest
   * frame at once replaced 5 to 10 frames a second at 1440p and 4K, one waiting frame 3.5, two
   * 0.5 to 1.9, for 11 to 19 ms more delay. */
  const val DEPTH=2
  /** How long the queue may stand above target before one waiting frame is dropped. */
  const val SHED_NS=1_000_000_000L
  /** A run without a jitter repeat this long lowers the target by one. */
  const val CLEAN_NS=10_000_000_000L
  private const val OUTAGE_NS=250_000_000L
 }
}
