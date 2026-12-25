package app.mygs.receiver

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.os.Handler
import android.os.Looper

/**
 * Calls [changed] on the main thread once the default network settles after a change (Wi-Fi joined
 * or left, a VPN such as Tailscale up or down). Not for the network that is default at the start.
 * With a VPN up the default network stays the VPN when Wi-Fi gives way to mobile data, so Wi-Fi
 * networks coming and going are watched too.
 */
class NetworkWatch(context:Context,private val changed:()->Unit):AutoCloseable {
 private val manager=context.getSystemService(ConnectivityManager::class.java)
 private val main=Handler(Looper.getMainLooper())
 private val settled=Runnable{changed()}
 @Volatile private var current:Network?=runCatching{manager?.activeNetwork}.getOrNull()
 private fun soon(){main.removeCallbacks(settled);main.postDelayed(settled,SETTLE_MS)}
 private val callback=object:ConnectivityManager.NetworkCallback(){
  override fun onAvailable(network:Network){if(network!=current){current=network;soon()}}
  override fun onLost(network:Network){if(network==current){current=null;soon()}}
 }
 /** Wi-Fi networks up now; the ones present at the start are not a change. */
 private val wifi=java.util.Collections.synchronizedSet(mutableSetOf<Network>()).apply{
  runCatching{manager?.allNetworks?.filter{manager.getNetworkCapabilities(it)?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)==true}?.let(::addAll)}
 }
 private val wifiCallback=object:ConnectivityManager.NetworkCallback(){
  override fun onAvailable(network:Network){if(wifi.add(network))soon()}
  override fun onLost(network:Network){if(wifi.remove(network))soon()}
 }
 init{
  runCatching{manager?.registerDefaultNetworkCallback(callback,main)}
  runCatching{manager?.registerNetworkCallback(NetworkRequest.Builder().addTransportType(NetworkCapabilities.TRANSPORT_WIFI).build(),wifiCallback,main)}
 }
 override fun close(){runCatching{manager?.unregisterNetworkCallback(callback)};runCatching{manager?.unregisterNetworkCallback(wifiCallback)};main.removeCallbacks(settled)}
 private companion object{const val SETTLE_MS=1500L}
}
