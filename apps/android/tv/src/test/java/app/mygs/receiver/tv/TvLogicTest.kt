package app.mygs.receiver.tv

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import app.mygs.core.library.*
import app.mygs.core.pads.*
import app.mygs.ui.*
import app.mygs.receiver.BuildConfig
import app.mygs.core.join.Roster
import app.mygs.receiver.DecodeSupport

class TvLogicTest {
 @Test fun uninstallAsksAsTheDesktopDoes(){
  assertEquals("Uninstall Hades?",uninstallQuestion("Hades"))
  assertEquals("Setup changes are lost. Mods and other files you added stay.",UNINSTALL_LOST)
 }

 @Test fun back_closes_an_open_search_before_the_screen_answers(){
  val nav=TvNav();var closed=0;var screen=0
  nav.onBack={screen++;false}
  nav.closeSearch={closed++}
  assertTrue(nav.goBack())
  assertEquals(1,closed);assertEquals(0,screen)
  nav.closeSearch=null
  assertEquals(BuildConfig.LAUNCHER,nav.goBack())   // Library root: MyGS TV may exit, the launcher stays
  assertEquals(1,screen)
 }

 @Test fun downloadsSitsBetweenLibraryAndDevicesAndLibraryStillOpensFirst() {
  assertEquals(listOf(Tab.SETTINGS, Tab.LIBRARY, Tab.DOWNLOADS, Tab.DEVICES), barTabs(launcher=false))
  assertEquals(Route.Home(Tab.LIBRARY), TvNav().top)
 }

 @Test fun barTabsPerFlavor() {
  assertEquals(listOf(Tab.LIBRARY, Tab.DOWNLOADS, Tab.CONTROLLERS, Tab.DEVICES), barTabs(launcher=true))
  assertEquals("Home", Tab.LIBRARY.label(launcher=true))
  assertEquals("Library", Tab.LIBRARY.label(launcher=false))
 }

 @Test fun lbRbFollowBarTabs() {
  assertEquals(Tab.CONTROLLERS, nextTab(Tab.DOWNLOADS, 1, launcher=true))
  assertEquals(null, nextTab(Tab.LIBRARY, -1, launcher=true))
  assertEquals(null, nextTab(Tab.DEVICES, 1, launcher=true))
  assertEquals(Tab.DEVICES, nextTab(Tab.DOWNLOADS, 1, launcher=false))
  // Settings sits outside the launcher's tabs: LB and RB from it go to Home.
  assertEquals(Tab.LIBRARY, nextTab(Tab.SETTINGS, 1, launcher=true))
 }

 private fun game(host:String,id:Char,name:String,key:String=name.lowercase(),ready:Boolean=true,running:Boolean=false,installed:Boolean=ready)=
  Game(host,id.toString().repeat(64),name,key,installed,ready,running,"steam",false)

 @Test fun a_game_page_never_opens_on_back(){
  assertEquals("main",gameEntry(MainAction.PLAY,wake=false))
  assertEquals("main",gameEntry(MainAction.INSTALL,wake=false))
  // A failed import this device may not retry: nothing stands in Download's place, so More takes the focus.
  assertEquals("more",gameEntry(MainAction.INSTALL,wake=false,JobActions(null,false)))
  assertEquals("main",gameEntry(MainAction.INSTALL,wake=false,JobActions("Retry",false)))
  assertEquals("main",gameEntry(MainAction.INSTALL,wake=false,JobActions(null,true)))
  assertEquals("more",gameEntry(MainAction.BACK,wake=false))   // offline or not ready: no Back button to land on
  assertEquals("wake",gameEntry(MainAction.BACK,wake=true))    // a sleeping host opens on Wake
 }

 @Test fun lists_scroll_only_to_show_a_hidden_item_with_margin(){
  val s=MinimalScroll(10f)
  assertEquals(0f,s.calculateScrollDistance(50f,100f,500f))      // fully shown: no move, whatever its zoom
  assertEquals(0f,s.calculateScrollDistance(20f,120f,500f))
  assertEquals(60f,s.calculateScrollDistance(450f,100f,500f))    // below: up by the overflow plus margin
  assertEquals(-15f,s.calculateScrollDistance(-5f,100f,500f))    // above: down to the margin
 }

 @Test fun playing_names_the_device_never_the_host(){
  val streamed=game("h",'a',"Hades",running=true)
  val roster=Roster(running=true,instance="i",screen="Phone")
  assertEquals("Phone",playingDevice(null,roster,streamed,"GamingPc"))
  // Played on the host's own screen, the host is the device.
  assertEquals("GamingPc",playingDevice(null,Roster(running=true,instance="i",local=true),streamed,"GamingPc"))
  assertEquals("GamingPc",playingDevice(null,null,streamed.copy(running=false,playedOnHost=true),"GamingPc"))
  // Not known yet: no name, never the host's.
  assertEquals(null,playingDevice(null,null,streamed,"GamingPc"))
  assertEquals(null,playingDevice(null,Roster(running=false),streamed,"GamingPc"))
  // The group's table wins.
  assertEquals("TV",playingDevice("TV",roster,streamed,"GamingPc"))
 }
}

/** In-memory SharedPreferences for JVM tests. */
class FakePrefs:android.content.SharedPreferences {
 val map=mutableMapOf<String,Any?>()
 override fun getAll()=map
 override fun getString(k:String,d:String?)=map[k] as String? ?:d
 override fun getStringSet(k:String,d:MutableSet<String>?)=d
 override fun getInt(k:String,d:Int)=map[k] as Int? ?:d
 override fun getLong(k:String,d:Long)=map[k] as Long? ?:d
 override fun getFloat(k:String,d:Float)=map[k] as Float? ?:d
 override fun getBoolean(k:String,d:Boolean)=map[k] as Boolean? ?:d
 override fun contains(k:String)=k in map
 override fun registerOnSharedPreferenceChangeListener(l:android.content.SharedPreferences.OnSharedPreferenceChangeListener?){}
 override fun unregisterOnSharedPreferenceChangeListener(l:android.content.SharedPreferences.OnSharedPreferenceChangeListener?){}
 override fun edit()=object:android.content.SharedPreferences.Editor{
  override fun putString(k:String,v:String?)=apply{map[k]=v}
  override fun putStringSet(k:String,v:MutableSet<String>?)=this
  override fun putInt(k:String,v:Int)=apply{map[k]=v}
  override fun putLong(k:String,v:Long)=apply{map[k]=v}
  override fun putFloat(k:String,v:Float)=apply{map[k]=v}
  override fun putBoolean(k:String,v:Boolean)=apply{map[k]=v}
  override fun remove(k:String)=apply{map.remove(k)}
  override fun clear()=apply{map.clear()}
  override fun commit()=true
  override fun apply(){}
 }
}

class GameFactsTest {
}

class TvSettingsTest {
 private fun tv(height:Int,fps:Int,codecs:List<String> =listOf("h264","hevc"))=DecodeSupport(codecs,height*16/9,height,fps,true,null)
}

class PageMotionTest {
 private val library=Route.Home(Tab.LIBRARY);private val devices=Route.Home(Tab.DEVICES);private val game=Route.Game("g")
 /** The page motion keeps the design tokens: peers slide their way, a deeper page grows in, Back shrinks it, reduced motion only fades. */
 @Test fun pages_move_by_their_kind_of_change(){
  assertEquals(PageMotion(Motion.PEER,Motion.MICRO,Motion.PEER,enterShift=1f/6,exitShift=-1f/6),pageMotion(library,devices,true,false))
  assertEquals(PageMotion(Motion.PEER,Motion.MICRO,Motion.PEER,enterShift=-1f/6,exitShift=1f/6),pageMotion(devices,library,false,false))
  assertEquals(PageMotion(Motion.DRILL,Motion.MICRO,Motion.DRILL,enterScale=0.94f,exitScale=1.04f),pageMotion(library,game,true,false))
  assertEquals(PageMotion(Motion.DRILL,Motion.MICRO,Motion.DRILL,enterScale=1.04f,exitScale=0.94f),pageMotion(game,library,false,false))
  assertEquals(PageMotion(Motion.MICRO,Motion.MICRO),pageMotion(library,game,true,true))
 }
}
