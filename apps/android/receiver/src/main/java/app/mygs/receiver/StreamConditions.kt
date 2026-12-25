package app.mygs.receiver

import android.annotation.SuppressLint
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothProfile
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.display.DisplayManager
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Debug
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.os.PowerManager
import android.util.Log
import android.view.Choreographer
import android.view.Display

/** One Wi-Fi reading; bssid is null when Android hides it (no location permission). */
data class LinkSample(val rssi:Int,val linkMbps:Int,val frequencyMhz:Int,val bssid:String?)

fun wifiBand(frequencyMhz:Int)=when(frequencyMhz){
 in 2400..2500->"2.4 GHz"
 in 4900..5924->"5 GHz"
 in 5925..7125->"6 GHz"
 else->null
}

/** What changed between two readings: a roam, a band switch, a channel switch or leaving Wi-Fi. */
fun linkChanges(old:LinkSample?,new:LinkSample?):List<String> {
 if(old==null)return emptyList()
 if(new==null)return listOf("left_wifi")
 return buildList{
  if(old.bssid!=null&&new.bssid!=null&&old.bssid!=new.bssid)add("roam")
  val from=wifiBand(old.frequencyMhz);val to=wifiBand(new.frequencyMhz)
  if(from!=to)add("band ${from?:old.frequencyMhz}->${to?:new.frequencyMhz}")
  else if(old.frequencyMhz!=new.frequencyMhz)add("channel ${old.frequencyMhz}->${new.frequencyMhz}MHz")
 }
}

/** Advice when losses line up with a 2.4 GHz link, where Bluetooth pads and remotes share the radio. */
fun linkAdvice(frequencyMhz:Int,bluetoothInput:Boolean?,lossy:Boolean):String? {
 if(wifiBand(frequencyMhz)!="2.4 GHz"||!lossy)return null
 return if(bluetoothInput==true)"Drops on 2.4 GHz Wi-Fi with a Bluetooth controller or remote connected. Use 5 GHz Wi-Fi or Ethernet."
 else "Drops on 2.4 GHz Wi-Fi. Use 5 GHz Wi-Fi or Ethernet."
}

/** Whether network-side drops (packet loss, window full, late), the ones a radio causes, reached
 * three in the 30 seconds before nowNs. */
fun DropLog.recentLinkLoss(nowNs:Long)=recent(nowNs-30_000_000_000L).count{!it.cause.byPts}>=3

/** Whether a Bluetooth input device is connected; null when Android does not let us tell
 * (Android 12 and later need the runtime Bluetooth permission, which the app does not ask for). */
@SuppressLint("MissingPermission")
fun bluetoothInputConnected(context:Context):Boolean? = runCatching {
 // 4 is BluetoothProfile.HID_HOST, hidden from the SDK.
 context.getSystemService(BluetoothManager::class.java)?.adapter?.getProfileConnectionState(4)==BluetoothProfile.STATE_CONNECTED
}.getOrNull()

@Suppress("DEPRECATION")
private fun readLink(context:Context):LinkSample? {
 val connectivity=context.getSystemService(ConnectivityManager::class.java)?:return null
 if(connectivity.getNetworkCapabilities(connectivity.activeNetwork)?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)!=true)return null
 val info=context.getSystemService(WifiManager::class.java)?.connectionInfo?:return null
 return LinkSample(info.rssi,info.linkSpeed,info.frequency,info.bssid?.takeIf{it!="02:00:00:00:00:00"})
}

private fun stat(name:String)=Debug.getRuntimeStat(name)?.toLongOrNull()?:0L

/** Records the stream's conditions into the stream log beside the drop lines, on the same clock:
 * Wi-Fi each second and its changes, scan broadcasts, Bluetooth input, ART GC pauses, main-looper
 * stalls over half a frame and thermal status. Diagnostics only; every part that Android refuses
 * is skipped. */
class StreamConditions(context:Context):AutoCloseable {
 private val app=context.applicationContext
 private val thread=HandlerThread("mygs-conditions").apply{start()}
 private val handler=Handler(thread.looper)
 private val main=Handler(Looper.getMainLooper())
 private var link:LinkSample?=null
 private var bluetooth:Boolean?=null
 private var refresh=0f
 private var gc=stat("art.gc.gc-count");private var gcMs=stat("art.gc.gc-time")
 private var blocking=stat("art.gc.blocking-gc-count");private var blockingMs=stat("art.gc.blocking-gc-time")
 @Volatile private var closed=false
 private val halfFrameNs=(500_000_000f/(app.getSystemService(DisplayManager::class.java)?.getDisplay(Display.DEFAULT_DISPLAY)?.refreshRate?.takeIf{it>1f}?:60f)).toLong()
 private val stallLock=Any()
 private var stalls=0;private var worstStallNs=0L;private var worstStallAt=0L
 private val frame=object:Choreographer.FrameCallback{
  override fun doFrame(frameTimeNanos:Long){
   if(closed)return
   val now=System.nanoTime();val late=now-frameTimeNanos
   if(late>halfFrameNs)synchronized(stallLock){stalls++;if(late>worstStallNs){worstStallNs=late;worstStallAt=now}}
   Choreographer.getInstance().postFrameCallback(this)
  }
 }
 private val network=object:ConnectivityManager.NetworkCallback(){
  override fun onAvailable(network:Network){log("network","available");handler.post(::sampleLink)}
  override fun onLost(network:Network){log("network","lost");handler.post(::sampleLink)}
 }
 private val scans=object:BroadcastReceiver(){override fun onReceive(context:Context,intent:Intent){log("wifi_scan","results")}}
 private val thermal=if(Build.VERSION.SDK_INT>=29)PowerManager.OnThermalStatusChangedListener{log("thermal","status=$it")} else null
 private val tick=object:Runnable{override fun run(){if(closed)return;sample();handler.postDelayed(this,1000)}}

 init {
  runCatching{app.getSystemService(ConnectivityManager::class.java)?.registerDefaultNetworkCallback(network,handler)}
  // Delivered without location on most versions; when it is not, scans simply do not show.
  runCatching{
   val filter=IntentFilter(WifiManager.SCAN_RESULTS_AVAILABLE_ACTION)
   if(Build.VERSION.SDK_INT>=33)app.registerReceiver(scans,filter,null,handler,Context.RECEIVER_NOT_EXPORTED) else app.registerReceiver(scans,filter,null,handler)
  }
  if(Build.VERSION.SDK_INT>=29)runCatching{app.getSystemService(PowerManager::class.java)?.let{log("thermal","status=${it.currentThermalStatus}");it.addThermalStatusListener({task->handler.post(task)},thermal!!)}}
  main.post{if(!closed)Choreographer.getInstance().postFrameCallback(frame)}
  handler.post(tick)
 }

 private fun log(kind:String,detail:String,timeNs:Long=System.nanoTime())=Log.i("MygsPlayback","$kind atMs=${atMs(timeNs)} $detail")

 private fun sampleLink(){
  val next=runCatching{readLink(app)}.getOrNull()
  linkChanges(link,next).forEach{log("wifi_change",it)}
  link=next
 }

 private fun sample(){
  sampleLink()
  link?.let{log("wifi","rssi=${it.rssi} linkMbps=${it.linkMbps} freqMhz=${it.frequencyMhz}")}
  // The panel's real refresh, at the start and whenever a mode switch changes it.
  val hz=runCatching{app.getSystemService(DisplayManager::class.java)?.getDisplay(Display.DEFAULT_DISPLAY)?.refreshRate}.getOrNull()?:0f
  if(hz!=refresh){refresh=hz;log("display","refreshHz=$hz")}
  val bt=bluetoothInputConnected(app)
  if(bt!=bluetooth){bluetooth=bt;log("bt_input","connected=${bt?:"unknown"}")}
  val count=stat("art.gc.gc-count");val time=stat("art.gc.gc-time");val blockCount=stat("art.gc.blocking-gc-count");val blockTime=stat("art.gc.blocking-gc-time")
  if(count>gc||blockCount>blocking)log("gc","count=${count-gc} ms=${time-gcMs} blocking=${blockCount-blocking} blockingMs=${blockTime-blockingMs}")
  gc=count;gcMs=time;blocking=blockCount;blockingMs=blockTime
  synchronized(stallLock){
   if(stalls>0)log("main_stall","count=$stalls maxMs=${worstStallNs/1_000_000}",worstStallAt)
   stalls=0;worstStallNs=0
  }
 }

 override fun close(){
  closed=true
  runCatching{app.getSystemService(ConnectivityManager::class.java)?.unregisterNetworkCallback(network)}
  runCatching{app.unregisterReceiver(scans)}
  if(Build.VERSION.SDK_INT>=29)runCatching{app.getSystemService(PowerManager::class.java)?.removeThermalStatusListener(thermal!!)}
  main.post{Choreographer.getInstance().removeFrameCallback(frame)}
  thread.quitSafely()
 }
}
