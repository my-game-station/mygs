package app.mygs.receiver

/** The user's latency choice: the audio cushion's base and largest target in milliseconds. The
 * picture is paced the same in every choice ([FramePacer]). */
enum class LatencyProfile(val id:String,val baseMs:Int,val maxMs:Int) {
 LOW("low",15,50),BALANCED("balanced",20,80),QUALITY("quality",40,120);
 val baseFrames get()=baseMs*AudioCushion.FRAMES_PER_MS
 val maxFrames get()=maxMs*AudioCushion.FRAMES_PER_MS
 companion object {
  /** Unknown or missing values fall back to Balanced, the pre-setting behavior. */
  fun parse(id:String?)=entries.firstOrNull{it.id==id}?:BALANCED
  /** Largest max across profiles, so the AudioTrack capacity covers any cushion. */
  val CAPACITY_FRAMES=entries.maxOf{it.maxFrames}
 }
}
