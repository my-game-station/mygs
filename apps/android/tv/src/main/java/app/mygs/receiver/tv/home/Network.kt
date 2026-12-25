package app.mygs.receiver.tv

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp
import app.mygs.ui.R

/** How this TV reaches the network, for the top bar's indicator. */
enum class NetLink{ETHERNET,WIFI,NO_INTERNET,OFFLINE}

/** Ethernet when it is up, else Wi-Fi; a link Android could not reach the internet over is NO_INTERNET. */
fun netLink(ethernet:Boolean,wifi:Boolean,validated:Boolean)=when{
 !ethernet&&!wifi->NetLink.OFFLINE
 !validated->NetLink.NO_INTERNET
 ethernet->NetLink.ETHERNET
 else->NetLink.WIFI
}

/** The default network's link, kept current by Android's network callback while the bar shows. */
@Composable
fun rememberNetLink():NetLink{
 val context=LocalContext.current
 var link by remember{mutableStateOf(NetLink.OFFLINE)}
 DisposableEffect(Unit){
  val cm=context.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
  fun read(caps:NetworkCapabilities?){
   link=netLink(caps?.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)==true,caps?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)==true,
    caps?.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)==true)
  }
  read(cm.activeNetwork?.let(cm::getNetworkCapabilities))
  val callback=object:ConnectivityManager.NetworkCallback(){
   override fun onCapabilitiesChanged(n:Network,caps:NetworkCapabilities)=read(caps)
   override fun onLost(n:Network)=read(null)
  }
  runCatching{cm.registerDefaultNetworkCallback(callback)}
  onDispose{runCatching{cm.unregisterNetworkCallback(callback)}}
 }
 return link
}

/** Where Select on the bar's Wi-Fi goes, most specific first: Android's Wi-Fi page, its network page, then Settings. */
val WIFI_SETTINGS=listOf(android.provider.Settings.ACTION_WIFI_SETTINGS,android.provider.Settings.ACTION_WIRELESS_SETTINGS,android.provider.Settings.ACTION_SETTINGS)

/** Starts the first of [actions] that [start] does not throw on; that action, or null when none opened. */
fun firstStarted(actions:List<String>,start:(String)->Unit)=actions.firstOrNull{runCatching{start(it)}.isSuccess}

/** Opens Android's Wi-Fi settings from the launcher, falling back along [WIFI_SETTINGS]. */
fun openWifiSettings(context:Context)=firstStarted(WIFI_SETTINGS){context.startActivity(android.content.Intent(it).addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK))}

/**
 * The bar's network icon: Wi-Fi, Ethernet, Wi-Fi in the warning colour without internet, or Wi-Fi crossed out
 * offline. White while [lit], over the bar's soft halo, which fades out with [lift].
 */
@Composable
fun NetIcon(link:NetLink,lit:Boolean,lift:()->Float={0f}){
 val ink=if(lit)Tv.Foreground else BarInk
 if(link==NetLink.ETHERNET)return Box(Modifier.barHalo(lift)){GlyphIcon(Glyph.ETHERNET,18.dp,ink)}
 Image(painterResource(if(link==NetLink.OFFLINE)R.drawable.ic_wifi_off else R.drawable.ic_wifi),
  when(link){NetLink.OFFLINE->"Offline";NetLink.NO_INTERNET->"No internet";else->"Wi-Fi"},Modifier.size(18.dp).barHalo(lift),
  colorFilter=ColorFilter.tint(if(link==NetLink.NO_INTERNET)Tv.Warn else ink))
}
