package app.mygs.receiver

import android.content.Context
import android.net.wifi.WifiManager
import android.util.Log

/** Keeps Wi-Fi out of power save while a stream plays: a sleeping radio delivers video in late
 * bursts. Hold it only while playing. Needs WAKE_LOCK; a refusal leaves the stream as it was.
 * Technique known from Moonlight Android's stream activity; written independently. */
class StreamWifiLock(context:Context):AutoCloseable {
 private val locks:List<WifiManager.WifiLock>
 /** Held for exactly the stream's lifetime, so the conditions recorder lives here too. */
 private val conditions=StreamConditions(context)
 init {
  val wifi=context.applicationContext.getSystemService(WifiManager::class.java)
  @Suppress("DEPRECATION")
  val modes=listOfNotNull(WifiManager.WIFI_MODE_FULL_HIGH_PERF,if(android.os.Build.VERSION.SDK_INT>=29)WifiManager.WIFI_MODE_FULL_LOW_LATENCY else null)
  locks=modes.mapNotNull{mode->runCatching{wifi?.createWifiLock(mode,"mygs-stream")?.apply{setReferenceCounted(false);acquire()}}.getOrNull()}
  Log.i("MygsPlayback","wifi_lock held=${locks.size} of ${modes.size}")
 }
 override fun close(){conditions.close();locks.forEach{runCatching{if(it.isHeld)it.release()}}}
}
