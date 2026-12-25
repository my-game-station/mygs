package app.mygs.core.start

import java.util.concurrent.ConcurrentHashMap

/** Where a start's time goes: one `MygsStart` logcat line per stage, with the milliseconds since the process started. */
object StartLog {
 private val seen=ConcurrentHashMap.newKeySet<String>()
 /** Logged the first time [stage] is reached in this process. */
 fun once(stage:String,detail:String=""){
  if(seen.add(stage))android.util.Log.i("MygsStart","t=${android.os.SystemClock.elapsedRealtime()-android.os.Process.getStartElapsedRealtime()} $stage $detail")
 }
}
