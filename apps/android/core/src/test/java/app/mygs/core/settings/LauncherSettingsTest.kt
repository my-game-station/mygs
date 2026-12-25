package app.mygs.core.settings

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class LauncherSettingsTest {
 @Test fun showDateDefaultsOnAndPersists(){
  val prefs=FakePrefs()
  assertTrue(LauncherSettings(prefs).showDate)
  LauncherSettings(prefs).changeShowDate(false)
  assertFalse(LauncherSettings(prefs).showDate)
 }

 @Test fun clientSettingsCarriesTheLauncherOnes(){
  val prefs=FakePrefs();ClientSettings(prefs,tv=true).launcher.changeShowDate(false)
  assertEquals(false,ClientSettings(prefs,tv=true).launcher.showDate)
 }
 @Test fun appOrderAndHiddenPersist(){
  val prefs=FakePrefs()
  LauncherSettings(prefs).apply{changeAppOrder(listOf("b","a"));hideApp("c");hideApp("d");showApp("d")}
  val again=LauncherSettings(prefs)
  assertEquals(listOf("b","a"),again.appOrder)
  assertEquals(setOf("c"),again.hiddenApps)
 }

 @Test fun aDismissalTakenBackIsListedAgainAfterARestartToo(){
  val prefs=FakePrefs()
  LauncherSettings(prefs).apply{dismissNotice("host:h:1");dismissNotice("host:h:2");keepNotice("host:h:1");keepNotice("host:h:9")}
  assertEquals(listOf("host:h:2"),LauncherSettings(prefs).dismissedNotices)
 }

 @Test fun emptyOrderReadsEmpty(){
  assertEquals(emptyList<String>(),LauncherSettings(FakePrefs()).appOrder)
 }
 @Test fun startOnAndInputsRow(){
  val prefs=FakePrefs()
  assertEquals("apps",LauncherSettings(prefs).startOn)
  assertTrue(LauncherSettings(prefs).showInputs)
  LauncherSettings(prefs).apply{changeStartOn("games");changeShowInputs(false)}
  assertEquals("games",LauncherSettings(prefs).startOn)
  assertFalse(LauncherSettings(prefs).showInputs)
  // An unknown value is not saved.
  LauncherSettings(prefs).changeStartOn("tiles")
  assertEquals("games",LauncherSettings(prefs).startOn)
 }

 @Test fun homePageRows(){
  val s=LauncherSettings(FakePrefs())
  fun ids(groups:List<RowGroup>)=groups.flatMap{g->g.rows.map{it.key}}
  assertEquals(listOf("home:start_on","home:inputs","home:show_date","home:hidden_apps","home:default_home",
   "home:oled_mode","home:turn_off","home:screensaver"),ids(launcherHomeRows(s,emptyList(),{})))
  // Each hidden app has a row that shows it again.
  s.hideApp("p");var opened=0
  val rows=launcherHomeRows(s,listOf("p" to "Player"),{opened++})
  val show=rows.flatMap{it.rows}.single{it.key=="home:hidden:p"} as RowSpec.Link
  show.open!!();assertEquals(emptySet<String>(),s.hiddenApps)
  (rows.flatMap{it.rows}.single{it.key=="home:default_home"} as RowSpec.Link).open!!();assertEquals(1,opened)
 }
 @Test fun oldWallpaperPrefsLoadAndAreIgnored(){
  // Saved before the owner removed the wallpaper choices: read as nothing, no row comes back.
  val prefs=FakePrefs()
  prefs.edit().putString("home.wallpaper","picture").putString("home.wallpaper_picture","color:dusk").putBoolean("home.slide_games",false)
   .putString("home.slide_folders","b1\nb2").putBoolean("home.slide_apps",true).putString("home.slide_colors","ember").putString("home.turn_off_after","2h").apply()
  val s=LauncherSettings(prefs)
  assertEquals("2h",s.turnOffAfter)
  assertFalse(launcherHomeRows(s,emptyList(),{}).flatMap{g->g.rows.map{it.key}}.any{it.startsWith("home:wallpaper")||it.startsWith("home:slide")})
 }
 @Test fun turnOffPersists(){
  val prefs=FakePrefs()
  LauncherSettings(prefs).apply{assertEquals("off",turnOffAfter);changeTurnOffAfter("2h");changeTurnOffAfter("3h")}
  assertEquals("2h",LauncherSettings(prefs).turnOffAfter)
  assertEquals(7_200_000L,LauncherSettings.turnOffMs("2h"));assertEquals(0L,LauncherSettings.turnOffMs("off"))
 }
 @Test fun turnOffShowsWhatItIsGiven(){
  // The TV passes Off while MyGS Launcher is not a device admin, whatever is saved.
  val s=LauncherSettings(FakePrefs());s.changeTurnOffAfter("1h")
  val row=launcherHomeRows(s,emptyList(),{},turnOff="off").flatMap{it.rows}.single{it.key=="home:turn_off"} as RowSpec.Pick<*>
  assertEquals("off",row.value)
 }
}
