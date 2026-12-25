package app.mygs.ui

import android.content.Context
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.wifi.WifiManager
import app.mygs.ui.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import app.mygs.core.hosts.PairedHost
import app.mygs.core.settings.ClientSettings
import app.mygs.core.stream.DeviceStream
import app.mygs.receiver.bluetoothInputConnected
import app.mygs.receiver.linkAdvice
import app.mygs.receiver.wifiBand
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.util.Locale

/**
 * Test connection for [host], on its Devices page: the highest clean rate, and "Use these settings", which saves the
 * suggestion as this device's own Picture and Streaming values ([settings]). There are no per-host values.
 */
@Composable
fun ConnectionTestRows(host:PairedHost,settings:ClientSettings) {
 val context=LocalContext.current
 val scope=rememberCoroutineScope()
 var supported by remember(host.address,host.id){mutableStateOf(false)}
 var result by remember(host.address,host.id){mutableStateOf<JSONObject?>(null)}
 var network by remember(host.address,host.id){mutableStateOf<List<String>>(emptyList())}
 var note by remember(host.address,host.id){mutableStateOf<String?>(null)}
 var testing by remember(host.address,host.id){mutableStateOf(false)}
 var applied by remember(host.address,host.id){mutableStateOf(false)}
 LaunchedEffect(host.id,host.address){supported=withContext(Dispatchers.IO){DeviceStream.supportsTest(DeviceStream.get(host))}}
 if(!supported)return
 val style=LocalControls.current.sizes
 LinkRow(if(testing)"Testing connection" else "Test connection","",onClick={
  if(!testing){
   testing=true;result=null;note=null;applied=false
   scope.launch{
    val (reply,link)=withContext(Dispatchers.IO){DeviceStream.test(host).let{it to connectionDetails(context,it?.optJSONObject("report"))}}
    testing=false
    result=reply?.optJSONObject("report")
    network=link
    if(result==null)note=when(reply?.optString("reason")){
     "stream-live"->"End your stream before testing the connection."
     "connection-test-busy"->"This host is already testing a connection."
     else->"Could not test the connection."
    }
   }
  }
 })

 result?.let{report->
  val rate=report.optInt("highest_clean_mbps")
  val jitter=metric(report.optDouble("jitter_ms",0.0))
  BasicText(if(rate>0)"Highest clean rate $rate Mbps" else "No clean rate",style=style.row)
  BasicText("Jitter $jitter ms",style=style.row)
  val steps=report.optJSONArray("steps")
  for(i in 0 until (steps?.length()?:0)){
   val step=steps?.optJSONObject(i)?:continue
   BasicText("${step.optInt("rate_mbps")} Mbps · ${metric(step.optDouble("loss_percent"))}% loss · ${metric(step.optDouble("jitter_ms"))} ms jitter",style=style.row)
  }
  for(line in network)BasicText(line,style=style.row)
  val suggestion=report.optJSONObject("suggestion")?.optJSONObject("settings")
  if(suggestion!=null){
   val codec=if(suggestion.optString("streaming.video_codec")=="hevc")"HEVC" else "H.264"
   val bitrate=suggestion.optInt("streaming.bitrate")
   val target=if(bitrate>0)"$bitrate Mbps" else "Automatic bitrate"
   val fps=suggestion.optInt("display.fps").takeIf{it>0}?.let{"$it FPS"}
   BasicText(listOfNotNull(suggestion.optString("display.resolution"),fps,target,codec).joinToString(" · "),style=style.row)
   LinkRow(if(applied)"Settings saved" else "Use these settings","",onClick={if(!applied){DeviceStream.use(suggestion,settings);applied=true}})
  }
 }
 note?.let{BasicText(it,style=style.row)}
}

private fun metric(value:Double)=String.format(Locale.getDefault(),"%.2f",value)

@Suppress("DEPRECATION")
private fun connectionDetails(context:Context,report:JSONObject?):List<String> = runCatching {
 val manager=context.getSystemService(ConnectivityManager::class.java)
 val caps=manager.getNetworkCapabilities(manager.activeNetwork)?:return emptyList()
 if(caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)&&caps.linkDownstreamBandwidthKbps==100_000)
  return listOf("100 Mbps Ethernet can limit 4K.")
 if(!caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI))return emptyList()
 val wifi=context.applicationContext.getSystemService(WifiManager::class.java).connectionInfo?:return emptyList()
 buildList{
  if(wifi.rssi in -126..0)add("Wi-Fi ${wifi.rssi} dBm")
  if(wifi.linkSpeed>0)add("Link speed ${wifi.linkSpeed} Mbps")
  wifiBand(wifi.frequency)?.let{add("Band $it")}
  if(wifi.rssi in -126..-68)add("Weak Wi-Fi signal (${wifi.rssi} dBm). Move the router or mesh closer, or use Ethernet.")
  val bluetooth=bluetoothInputConnected(context)
  if(bluetooth==true)add("Bluetooth controller or remote connected")
  val steps=report?.optJSONArray("steps")
  val lossy=(0 until (steps?.length()?:0)).any{(steps?.optJSONObject(it)?.optDouble("loss_percent")?:0.0)>0}
  linkAdvice(wifi.frequency,bluetooth,lossy)?.let(::add)
 }
}.getOrDefault(emptyList())

