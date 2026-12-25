package app.mygs.receiver

/** Estimates unplayed PCM for concealment between playback-head reads on the audio thread. */
internal class AudioPollLevel {
 private var sampled=false
 private var sampledAtNs=0L
 private var trackDryAtNs=0L

 internal inline fun queuedNs(nowNs:Long,pcmFrames:Int,readTrackFrames:()->Int):Long {
  if(!sampled||nowNs-sampledAtNs>=SAMPLE_INTERVAL_NS){
   trackDryAtNs=nowNs+MediaTimes.framesToNs(readTrackFrames().toLong())
   sampledAtNs=nowNs
   sampled=true
  }
  // Only the track drains with time. PCM still waiting to be written is counted in full.
  return (trackDryAtNs-nowNs).coerceAtLeast(0L)+MediaTimes.framesToNs(pcmFrames.toLong())
 }

 internal inline fun written(frames:Int,clock:()->Long){
  if(!sampled)return
  // If the track can empty before the next sample, start new audio no earlier than the write.
  if(trackDryAtNs-sampledAtNs<SAMPLE_INTERVAL_NS){
   val nowNs=clock()
   if(trackDryAtNs-nowNs<0)trackDryAtNs=nowNs
  }
  trackDryAtNs+=MediaTimes.framesToNs(frames.toLong())
 }

 fun reset(){sampled=false}

 companion object {
  internal const val SAMPLE_INTERVAL_NS=2_000_000L
 }
}
