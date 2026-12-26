package app.mygs.core.settings

import android.content.SharedPreferences
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/** The choices kept on this TV alone: MyGS Launcher's Settings › Home, and for both TV apps the clock's date and what was seen in Notifications. */
class LauncherSettings(private val prefs:SharedPreferences){
 /** The clock in the top bar shows the date under the time. */
 var showDate by mutableStateOf(prefs.getBoolean("home.show_date",true));private set
 fun changeShowDate(v:Boolean){showDate=v;prefs.edit().putBoolean("home.show_date",v).apply()}
 /** The Apps row's order by package; apps not in it follow by name. */
 var appOrder by mutableStateOf(list("home.app_order"));private set
 /** Apps left off the Apps row. */
 var hiddenApps by mutableStateOf(list("home.hidden_apps").toSet());private set
 fun changeAppOrder(v:List<String>){appOrder=v;save("home.app_order",v)}
 fun hideApp(pkg:String){hiddenApps=hiddenApps+pkg;save("home.hidden_apps",hiddenApps)}
 fun showApp(pkg:String){hiddenApps=hiddenApps-pkg;save("home.hidden_apps",hiddenApps)}

 /** The row Home opens on: "apps" (default) or "games". */
 var startOn by mutableStateOf(prefs.getString("home.start_on",null)?.takeIf{it in START_ON}?:"apps");private set
 fun changeStartOn(v:String){if(v !in START_ON)return;startOn=v;prefs.edit().putString("home.start_on",v).apply()}
 /** The Inputs row above Apps. */
 var showInputs by mutableStateOf(prefs.getBoolean("home.show_inputs",true));private set
 fun changeShowInputs(v:Boolean){showInputs=v;prefs.edit().putBoolean("home.show_inputs",v).apply()}
 /** Inputs left off the Inputs row, by input id. */
 var hiddenInputs by mutableStateOf(list("home.hidden_inputs").toSet());private set
 fun hideInput(id:String){hiddenInputs=hiddenInputs+id;save("home.hidden_inputs",hiddenInputs)}
 fun showInput(id:String){hiddenInputs=hiddenInputs-id;save("home.hidden_inputs",hiddenInputs)}

 // The wallpaper and slideshow keys (home.wallpaper, home.slide_*) are no longer read: removed by.

 /** The screensaver turns the TV off after this long: one of [TURN_OFF]. Works only while MyGS Launcher is a device admin. */
 var turnOffAfter by mutableStateOf(prefs.getString("home.turn_off_after",null)?.takeIf{it in TURN_OFF}?:"off");private set
 fun changeTurnOffAfter(v:String){if(v !in TURN_OFF)return;turnOffAfter=v;prefs.edit().putString("home.turn_off_after",v).apply()}

 /** The screensaver's always-on stage moves the clock and badges across the screen, like the old DVD logo (OLED TVs). */
 var oledMode by mutableStateOf(prefs.getBoolean("home.oled_mode",true));private set
 fun changeOledMode(v:Boolean){oledMode=v;prefs.edit().putBoolean("home.oled_mode",v).apply()}
 /** Notifications: the bell marks what arrived after it was last opened (unix ms). */
 private val noticesSeen by lazy{mutableStateOf(firstSeen("home.notices_seen"))}
 val noticesSeenAt get()=noticesSeen.value
 fun seeNotices(at:Long){noticesSeen.value=at;prefs.edit().putLong("home.notices_seen",at).apply()}
 /** Notifications dismissed on this TV, by key, the newest [NOTICE_KEEP]: a host may still list one until its next poll. */
 var dismissedNotices by mutableStateOf(list("home.notices_dismissed"));private set
 fun dismissNotice(key:String){dismissedNotices=(dismissedNotices-key+key).takeLast(NOTICE_KEEP);save("home.notices_dismissed",dismissedNotices)}
 /** Its host did not take the dismissal: listed again. */
 fun keepNotice(key:String){if(key !in dismissedNotices)return;dismissedNotices=dismissedNotices-key;save("home.notices_dismissed",dismissedNotices)}

 /** A "seen up to" time, set to now the first time the launcher reads it (never on load): what happened before the launcher came is not news. */
 private fun firstSeen(key:String)=prefs.getLong(key,-1L).takeIf{it>=0}?:System.currentTimeMillis().also{prefs.edit().putLong(key,it).apply()}
 // Lists are kept one package per line: package names never hold a line break.
 private fun list(key:String)=prefs.getString(key,null)?.split('\n')?.filter{it.isNotEmpty()}?:emptyList()
 private fun save(key:String,v:Collection<String>){prefs.edit().putString(key,v.joinToString("\n")).apply()}
 companion object{
  const val NOTICE_KEEP=200;val START_ON=listOf("apps","games")
  val TURN_OFF=listOf("off","1h","2h","4h")
  /** How long [v] of [TURN_OFF] is in ms; 0 for Off. */
  fun turnOffMs(v:String)=when(v){"1h"->3_600_000L;"2h"->7_200_000L;"4h"->14_400_000L;else->0L}
 }
}

/** The clock's date: on Settings › Home in MyGS Launcher, on App in MyGS TV. */
fun showDateRow(s:LauncherSettings)=RowSpec.Toggle("home:show_date",SettingInfo("Show date","The date under the clock.",listOf("Default" to "On")),s.showDate,s::changeShowDate)

/**
 * MyGS Launcher's Settings › Home: where Home opens, its rows and clock, the apps left off the Apps row ([hidden]: package
 * to name, one row each that shows it again), and Android's own home page. Android's settings are Settings' own first entry.
 */
fun launcherHomeRows(s:LauncherSettings,hidden:List<Pair<String,String>>,openHomeSettings:()->Unit,
 openScreensaver:()->Unit={},
 /** Turn off after asks to be a device admin. */
 turnOff:String=s.turnOffAfter,changeTurnOff:(String)->Unit=s::changeTurnOffAfter)=listOfNotNull(
 RowGroup("home","Home",GroupIcon.Section("launcher:home"),listOf(
  RowSpec.Pick("home:start_on",SettingInfo("Start on","The row Home opens on.",listOf("Default" to "Apps")),listOf(Choice("apps","Apps"),Choice("games","Games")),s.startOn,s::changeStartOn),
  RowSpec.Toggle("home:inputs",SettingInfo("Inputs row","The TV's inputs above your apps.",listOf("Default" to "On")),s.showInputs,s::changeShowInputs),
  showDateRow(s),
  RowSpec.Link("home:hidden_apps",SettingInfo("Hidden apps","Apps left off the Apps row. Choose one below to show it again."),if(hidden.isEmpty())"None" else "${hidden.size}"),
  RowSpec.Link("home:default_home",SettingInfo("Default home app","Android's choice of the app the Home button opens."),"",open=openHomeSettings),
 )),
 // MyGS Launcher's own screensaver: the games' art, then dimmed, then black with the clock.
 RowGroup("screensaver","Screensaver",GroupIcon.Section("launcher:screensaver"),listOf(
  RowSpec.Toggle("home:oled_mode",SettingInfo("OLED mode","When the screen goes black, the clock moves slowly around it.",listOf("Default" to "On")),s.oledMode,s::changeOledMode),
  RowSpec.Pick("home:turn_off",SettingInfo("Turn off after","The screensaver turns the TV off after this long. MyGS Launcher asks once to be allowed to.",listOf("Default" to "Off")),
   listOf(Choice("off","Off"),Choice("1h","1 hour"),Choice("2h","2 hours"),Choice("4h","4 hours")),turnOff,changeTurnOff),
  RowSpec.Link("home:screensaver",SettingInfo("Screensaver","Android's choice of screensaver and when it starts."),"",open=openScreensaver),
 )),
 hidden.takeIf{it.isNotEmpty()}?.let{apps->RowGroup("hidden","Hidden apps",GroupIcon.Section("launcher:hidden"),apps.map{(pkg,name)->
  RowSpec.Link("home:hidden:$pkg",SettingInfo(name,"Shows this app on the Apps row again."),"Show",open={s.showApp(pkg)})
 })},
)
