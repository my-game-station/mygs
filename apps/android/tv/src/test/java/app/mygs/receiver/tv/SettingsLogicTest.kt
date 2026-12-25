package app.mygs.receiver.tv

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import app.mygs.core.settings.*
import app.mygs.core.stream.*
import app.mygs.ui.*
import app.mygs.core.panel.parsePage
import app.mygs.receiver.DecodeSupport

class SettingsLogicTest {

 /** A served Settings page (host-described UI), drawn through the shared renderer. */
 private fun served(name:String)=parsePage(JSONObject(generateSequence(File(System.getProperty("user.dir")).absoluteFile){it.parentFile}
  .map{File(it,"core/page/tests/fixtures/$name")}.first{it.isFile}.readText()).let{it.optJSONObject("page")?:it}.toString())

 @Test fun categories_and_groups_keep_their_order(){
  assertEquals(listOf("app","picture","streaming","extensions","about"),categoryIds(false))
  assertEquals(listOf("home","app","picture","streaming","extensions","about"),categoryIds(true))
  assertEquals(setOf("app","picture","streaming"),SERVED_PAGES)
  // The served sections in the host's order, each a TV group with the same rows.
  val groups=describedGroups(served("settings-built-streaming.json"),"GamingPc"){}
  assertEquals(listOf("streaming-video","streaming-audio","streaming-delivery","streaming-host-output"),groups.map{it.tv().id})
 }

 /** The bundled TV pages (no host yet) hold every served category; Streaming keeps this TV's Automatic bitrate after the codec. */
 @Test fun bundled_tv_pages_draw_every_served_category_with_their_chrome(){
  val bundle=generateSequence(File(System.getProperty("user.dir")).absoluteFile){it.parentFile}
   .map{File(it,"apps/android/core/src/main/assets/settings/tv.json")}.first{it.isFile}.readText()
  for(id in SERVED_PAGES)assertTrue(id,bundledPage(bundle,id)!=null)
  val s=ClientSettings(FakePrefs())
  val streaming=withChrome(describedGroups(parsePage(bundledPage(bundle,"streaming")!!),"GamingPc"){},s,{}).flatMap{it.rows}.map{it.key}
  assertEquals(streaming.indexOf("streaming.video_codec")+1,streaming.indexOf("streaming:auto_bitrate"))
  // The TV has no controller rows, so no Test vibration.
  assertFalse("app:test_vibration" in streaming)
 }

 /** B goes back a level; a served page opens on its first row, never on a Back control (there is none). */
 @Test fun b_is_back_and_focus_never_lands_on_back(){
  assertEquals(SettingsBack.TO_CARDS,settingsBack(true,true,false))
  val keys=describedGroups(served("settings-built-streaming.json"),"GamingPc"){}.flatMap{it.rows}.map{it.key}
  assertEquals(keys.first(),entryRow(keys,null))
  assertFalse(keys.any{it.contains("back",ignoreCase=true)})
 }


 /** Automatic bitrate stores 0; a fixed bitrate snaps to the desktop's steps without its 0 (the served page decides which row shows). */
 @Test fun automatic_bitrate_stores_zero_and_a_fixed_one_keeps_the_steps(){
  val prefs=FakePrefs();val s=ClientSettings(prefs)
  assertEquals(0,s.bitrateMbps)
  s.changeAutoBitrate(false)
  assertEquals(20,ClientSettings(prefs).bitrateMbps)
  assertEquals(20_000,StreamSetup.preferences(s).bitrateKbps)
  // The fixed steps are the desktop's without its 0: the slider stops at 5 and never turns Automatic on itself.
  assertEquals(ClientSettings.BITRATE_STEPS.drop(1),ClientSettings.FIXED_BITRATES)
  assertEquals(null,SliderRange(ticks=ClientSettings.FIXED_BITRATES).step(5,false))
  s.changeAutoBitrate(true)
  assertEquals(0,ClientSettings(prefs).bitrateMbps);assertEquals(null,StreamSetup.preferences(s).bitrateKbps)
  // An older build's value between two points is kept until it is moved, then goes to the next point that way (Settings and the overlay share the slider).
  s.changeBitrateMbps(50)
  val track=SliderRange(ticks=ClientSettings.FIXED_BITRATES)
  assertEquals(60,track.step(50,true));assertEquals(45,track.step(50,false))
 }

 /** The bar's place and the overlay's one stepper read the same two settings. */
 @Test fun the_bar_and_the_overlay_stepper_share_their_settings(){
  val prefs=FakePrefs();val s=ClientSettings(prefs)
  s.changeBarPosition("bottom_right");s.changeStats(false)
  assertEquals("off",BarPosition.choice(ClientSettings(prefs).stats,ClientSettings(prefs).barPosition))
  s.changeStats(true);assertEquals("bottom_right",BarPosition.choice(ClientSettings(prefs).stats,ClientSettings(prefs).barPosition))
  assertEquals(BarPosition.CHOICES.drop(1),BarPosition.PLACES)
 }


 @Test fun back_closes_one_level_and_does_nothing_once_the_tab_was_left(){
  assertEquals(SettingsBack.PASS,settingsBack(true,false,false))
  assertEquals(SettingsBack.TO_CARDS,settingsBack(true,true,false));assertEquals(SettingsBack.CLOSE_EXTENSION,settingsBack(true,true,true))
  // A group's Advanced page closes to its Advanced row before the category closes to the cards.
  assertEquals(SettingsBack.CLOSE_ADVANCED,settingsBack(true,true,false,advancedOpen=true));assertEquals(SettingsBack.PASS,settingsBack(false,true,false,advancedOpen=true))
  // Still composed while it slides away: B belongs to the page that replaced it.
  assertEquals(SettingsBack.PASS,settingsBack(false,true,false));assertEquals(SettingsBack.PASS,settingsBack(false,true,true))
  // An open list: B closes it on its own screen and is passed on, list untouched, once that screen was left.
  var closed=0
  assertTrue(menuBack(true){closed++});assertEquals(1,closed)
  assertFalse(menuBack(false){closed++});assertEquals(1,closed)
 }

 @Test fun the_opening_focus_asks_until_something_on_the_screen_holds_it(){
  assertTrue(opensFocus(true,null,false,lastMoveAt=10,opened=20))
  assertFalse(opensFocus(true,"app",false,10,20))   // a category or a row holds it
  assertFalse(opensFocus(true,null,true,10,20))     // an open list holds it
  assertFalse(opensFocus(true,null,false,30,20))    // the user moved since
  assertFalse(opensFocus(false,null,false,10,20))   // the tab was left
 }

 @Test fun a_rows_explanation_stays_while_its_own_list_is_open(){
  assertEquals("streaming:chroma",infoAfterBlur("streaming:chroma","streaming:chroma",true))
  assertEquals(null,infoAfterBlur("streaming:chroma","streaming:chroma",false))
  assertEquals("streaming:codec",infoAfterBlur("streaming:codec","streaming:chroma",false))
 }

 @Test fun about_scrolls_by_half_a_pane_and_stops_at_its_ends(){
  assertEquals(200,aboutScrollBy(true,0,650,400));assertEquals(50,aboutScrollBy(true,600,650,400));assertEquals(0,aboutScrollBy(true,650,650,400))
  assertEquals(-200,aboutScrollBy(false,650,650,400));assertEquals(-50,aboutScrollBy(false,50,650,400));assertEquals(0,aboutScrollBy(false,0,650,400))
  // A page that fits does not move.
  assertEquals(0,aboutScrollBy(true,0,0,400));assertEquals(0,aboutScrollBy(false,0,0,400))
 }

 /** LT and RT open the next category in place: focus goes straight to its remembered row, else its first, else the anchor (null). */
 @Test fun a_category_opens_on_its_remembered_row_its_first_or_the_anchor(){
  val rows=listOf("app:motion","app:sounds","app:stats")
  assertEquals("app:sounds",entryRow(rows,"app:sounds"))
  assertEquals("app:motion",entryRow(rows,null))
  assertEquals("app:motion",entryRow(rows,"extensions:h:gone"))  // the remembered row left (its host went offline)
  assertEquals(null,entryRow(emptyList(),"app:sounds"))          // About, emulators being read
  // Five categories, no wrap: LT on the first and RT on the last change nothing.
  assertEquals(1,stepIndex(5,0,1));assertEquals(3,stepIndex(5,4,-1))
  assertEquals(null,stepIndex(5,0,-1));assertEquals(null,stepIndex(5,4,1))
 }

 @Test fun about_names_this_tvs_device_screen_decoder_and_hosts(){
  val facts=aboutFacts("Living room","Example TV","11",DecodeSupport(listOf("h264","hevc"),3840,2160,60,false,"This TV shows no HDR"),2,1)
  assertEquals(listOf("Device","Screen","Decoder","Hosts"),facts.map{it.label})
  assertEquals(listOf("Living room","3840 × 2160","H.264, HEVC","2 in the group"),facts.map{it.value})
  assertEquals(listOf("Example TV · Android 11","This TV shows no HDR","Up to 60 frames a second","1 online"),facts.map{it.detail})
  assertEquals(4,facts.map{it.icon}.toSet().size)
  val unknown=aboutFacts("TV","","",null,0,0)
  assertEquals(listOf("TV","Unknown","Unknown","0 in the group"),unknown.map{it.value});assertEquals(listOf("","","","0 online"),unknown.map{it.detail})
  assertEquals(listOf("epic","ps5","steam"),aboutSources(listOf("steam","epic","","steam","ps5")))
  // Named as on the desktop, and two ids of one store show once.
  assertEquals(listOf("epic","ps5","steam"),aboutSources(listOf("steam","epic","ps5","kytyps5","Epic Games Store")))
  assertEquals(listOf("Steam","Epic Games","KytyPS5","Added by you","PPSSPP"),listOf("steam","epic","ps5","local","ppsspp").map(::aboutSourceName))
 }

 /** The TV's About says what the desktop's says (About.svelte), in the TV's words: "host", never the desktop's word for it. */
 @Test fun about_follows_the_desktops_page(){
  val file=generateSequence(File(System.getProperty("user.dir")).absoluteFile){it.parentFile}.map{File(it,"apps/desktop-native/assets/i18n/en.json")}.first{it.isFile}
  val desktop=file.readText().replace(Regex("\\s+")," ")
  assertTrue(ABOUT_STORY[0] in desktop);assertTrue("MyGS starts it, streams it and keeps your progress safe." in ABOUT_STORY[1])
  assertEquals(4,ABOUT_POINTS.size);assertEquals(4,ABOUT_POINTS.map{it.first}.toSet().size)
  for((_,title,_) in ABOUT_POINTS)assertTrue(title,"\"$title\"" in desktop)
  for((_,_,text) in ABOUT_POINTS.take(3))assertTrue(text,text in desktop)
  val words=ABOUT_STORY+ABOUT_POINTS.flatMap{listOf(it.second,it.third)}+ABOUT_CREDITS.flatMap{listOf(it.first,it.second)}
  assertTrue(words.none{Regex("\\bPC\\b").containsMatchIn(it)||"computer" in it.lowercase()||Char(0x2014) in it})
 }
 @Test fun searchStillFindsAndroidSettings(){
  // The Home row is gone: the entry above the categories is the hit.
  assertEquals(listOf(ANDROID_HIT),searchAll("android",emptyList(),emptyList(),listOf(ANDROID_HIT)).settings)
 }
}
