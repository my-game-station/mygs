package app.mygs.receiver.tv

import org.junit.Assert.assertEquals
import org.junit.Test

class NetworkTest {
 @Test fun ethernetWinsOverWifiAndNothingIsOffline(){
  assertEquals(NetLink.ETHERNET,netLink(ethernet=true,wifi=true,validated=true))
  assertEquals(NetLink.WIFI,netLink(ethernet=false,wifi=true,validated=true))
  assertEquals(NetLink.NO_INTERNET,netLink(ethernet=false,wifi=true,validated=false))
  assertEquals(NetLink.OFFLINE,netLink(ethernet=false,wifi=false,validated=false))
 }
 @Test fun wifiSettingsFallBackToWirelessThenSettings(){
  assertEquals(listOf(android.provider.Settings.ACTION_WIFI_SETTINGS,android.provider.Settings.ACTION_WIRELESS_SETTINGS,android.provider.Settings.ACTION_SETTINGS),WIFI_SETTINGS)
  val tried=mutableListOf<String>()
  assertEquals(WIFI_SETTINGS[0],firstStarted(WIFI_SETTINGS){tried+=it})
  assertEquals(WIFI_SETTINGS.take(1),tried)
  tried.clear()
  assertEquals(WIFI_SETTINGS[1],firstStarted(WIFI_SETTINGS){tried+=it;if(it==WIFI_SETTINGS[0])throw IllegalStateException()})
  assertEquals(WIFI_SETTINGS.take(2),tried)
  assertEquals(WIFI_SETTINGS[2],firstStarted(WIFI_SETTINGS){if(it!=WIFI_SETTINGS[2])throw IllegalStateException()})
  assertEquals(null,firstStarted(WIFI_SETTINGS){throw IllegalStateException()})
 }
}
