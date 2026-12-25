package app.mygs.ui

import android.content.Context
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.wifi.WifiManager
import android.os.SystemClock
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.padding
// Figures stay in English and read left to right in every language.
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.mygs.core.stream.StreamPlayer
import app.mygs.core.stream.UDP_BLOCKED_TEXT
import app.mygs.core.stream.lowText
import app.mygs.core.stream.udpBlocked
import app.mygs.receiver.bluetoothInputConnected
import app.mygs.receiver.linkAdvice
import app.mygs.receiver.recentLinkLoss
import app.mygs.receiver.wifiBand
import kotlinx.coroutines.delay
import org.json.JSONObject
import java.util.Locale

/** Samples once per second while visible. Decoder and native counters stay on their owners. */
@Composable
fun StreamStatsOverlay(player:StreamPlayer,modifier:Modifier=Modifier){
 val context=LocalContext.current
 var lines by remember(player){mutableStateOf("")}
 LaunchedEffect(player,context){
  var generation:Long?=null
  var lastFrames=0L
  var lastAt=0L
  while(true){
   val sample=player.streamStats()
   val facts=player.facts
   if(sample!=null&&facts!=null){
    val now=SystemClock.elapsedRealtime()
    val video=sample.video
    val fps=if(generation==sample.generation&&now>lastAt)
     (video.renderedFrames-lastFrames).coerceAtLeast(0)*1000.0/(now-lastAt) else null
    lastFrames=video.renderedFrames
    lastAt=now
    generation=sample.generation
    val net=sample.network
    lines=buildString{
     appendLine("${facts.width}×${facts.height}@${facts.fps}  ${facts.codec.uppercase(Locale.ROOT)}  ${if(net.optBoolean("udp"))"UDP" else "QUIC"}")
     if(udpBlocked(net))appendLine(UDP_BLOCKED_TEXT)
     appendLine("${metric(net.number("bitrate_mbps"))} Mbps received")
     appendLine("Loss ${metric(net.number("loss_percent"),2,"%")} · ${metric(net.number("total_loss_percent"),2,"%")} total")
     appendLine("FEC repairs ${net.optLong("repaired_frames")} · freezes ${video.freezes} (${video.lastFreezeMs} ms)")
     appendLine("Dropped ${net.optLong("dropped_frames")+video.droppedFrames+video.rendererDroppedFrames+video.gatedVideoFrames} · late ${net.optLong("late_frames")}")
     latencyLine(net.number("capture_ms"),net.number("host_ms"),net.number("rtt_ms"))?.let{appendLine(it)}
     appendLine("Decode ${metric(video.decodeUs?.div(1000.0),1," ms")} · present ${metric(fps,1," fps")} · screen ${metric(screenHz(context),2," Hz")}")
     appendLine("1% low ${lowText(video.lowFps,video.worstFrameMs)?:"--"}")
     appendLine("Receiver CPU ${metric(net.number("cpu_cores"),2," cores")}")
     if(player.padMouse)appendLine("Mouse mode (hold Start to leave)")
     net.number("loss_period_secs")?.let{appendLine("Loss repeats every ${it.toLong()} s")}
     append(networkLabel(context,sample.drops?.recentLinkLoss(System.nanoTime())==true))
    }
   }else{lines="";generation=null}
   delay(1000)
  }
 }
 if(lines.isNotEmpty())LeftToRight{BasicText(lines,modifier.background(Color.Black.copy(alpha=0.72f)).padding(8.dp),
  style=TextStyle(color=Color.White,fontSize=14.sp,lineHeight=18.sp))}
}

/** The panel's real refresh rate now. */
private fun screenHz(context:Context)=runCatching{context.getSystemService(android.hardware.display.DisplayManager::class.java)?.getDisplay(android.view.Display.DEFAULT_DISPLAY)?.refreshRate?.toDouble()}.getOrNull()

/** "Capture 2.5  Encode 4.2  RTT 12.0 ms" with only the known figures. */
internal fun latencyLine(captureMs:Double?,hostMs:Double?,rttMs:Double?)=
 listOfNotNull(captureMs?.let{"Capture ${metric(it)}"},hostMs?.let{"Encode ${metric(it)}"},rttMs?.let{"RTT ${metric(it)}"})
  .joinToString("  ").takeIf{it.isNotEmpty()}?.plus(" ms")

private fun JSONObject.number(key:String)=optDouble(key).takeIf{it.isFinite()}
private fun metric(value:Double?,digits:Int=1,unit:String="")=
 value?.let{String.format(Locale.ROOT,"%.${digits}f",it)+unit}?:"--"

@Suppress("DEPRECATION")
private fun networkLabel(context:Context,lossy:Boolean):String {
 val connectivity=context.getSystemService(ConnectivityManager::class.java)?:return "Ethernet"
 val network=connectivity.activeNetwork
 if(connectivity.getNetworkCapabilities(network)?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)!=true)return "Ethernet"
 val info=context.applicationContext.getSystemService(WifiManager::class.java)?.connectionInfo
 val band=info?.frequency?.let(::wifiBand)?:"--"
 val rssi=info?.rssi?.takeIf{it in -126..0}?.let{"$it dBm"}?:"--"
 val speed=info?.linkSpeed?.takeIf{it>0}?.let{"$it Mbps"}?:"--"
 val advice=if(lossy&&info!=null)linkAdvice(info.frequency,bluetoothInputConnected(context),true) else null
 return "Wi-Fi $rssi · $speed · $band"+(advice?.let{"\n$it"}?:"")
}
