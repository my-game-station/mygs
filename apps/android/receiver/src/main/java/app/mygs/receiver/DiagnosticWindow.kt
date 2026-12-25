package app.mygs.receiver

/** Worker-confined, monotonic observation window. Never sleeps or changes media decisions. */
internal class DiagnosticWindow(private val intervalNs:Long=1_000_000_000L) {
 data class Summary(val samples:Long,val maxDurationNs:Long)
 private var started:Long?=null
 private var samples=0L
 private var maxDurationNs=0L
 fun sample(nowNs:Long,durationNs:Long=0):Summary? {
  samples++;maxDurationNs=maxOf(maxDurationNs,durationNs)
  val start=started
  if(start==null){started=nowNs;return null}
  if(nowNs-start<intervalNs)return null
  val summary=Summary(samples,maxDurationNs)
  started=nowNs;samples=0;maxDurationNs=0
  return summary
 }
}
