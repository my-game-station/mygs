package app.mygs.core.settings

import app.mygs.core.panel.PanelReply
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

class DescribedSettingsTest {
 private val page=generateSequence(File(System.getProperty("user.dir")).absoluteFile){it.parentFile}
  .map{File(it,"core/page/tests/fixtures/settings-served.json")}.first{it.isFile}.readText()
 private val reply="""{"host":"Den","page":$page}"""
 private val prefs=FakePrefs()
 private val settings=ClientSettings(prefs)
 private val cache=DescribedCache(FakePrefs())
 private val calls=mutableListOf<Triple<String,String,JSONObject?>>()
 private var answer:(String,JSONObject?)->PanelReply? ={_,_->PanelReply(200,reply)}
 private var online=listOf("den" to "Den")
 private val kept=mutableListOf<String>()
 private val work=ArrayDeque<()->Unit>()
 private val pages=DescribedSettings("phone",{_,m,p,b,_->calls+=Triple(m,p,b);answer(m,b)},{online},cache,settings,{JSONObject().put("max_fps",60)},{null},
  {work.addLast(it)},{it()},{k,_->kept+=k})
 private fun run(){while(work.isNotEmpty())work.removeFirst()()}
 private fun row(id:String)=pages.groups("streaming")!!.flatMap{it.all}.single{it.key==id}

 @Test fun a_read_carries_form_facts_values_and_locale(){
  assertNull(pages.groups("streaming"))
  pages.load("streaming");run()
  val (method,path,body)=calls.single()
  assertEquals("GET" to "/mygs/v1/settings/pages/streaming",method to path)
  assertEquals("phone",body!!.getString("form"))
  assertEquals(60,body.getJSONObject("facts").getInt("max_fps"))
  assertEquals("adaptive",body.getJSONObject("deviceValues").getString("streaming.fec"))
  assertEquals("en",body.getString("locale"))
  assertEquals("Den",pages.host)
  assertEquals(reply,cache.load("phone:streaming:en"))
 }

 @Test fun device_reply_applies_to_the_same_pref(){
  pages.load("streaming");run()
  answer={m,b->if(m=="PUT")PanelReply(200,"""{"host":"Den","store":"device","value":"on","page":$page}""") else PanelReply(200,reply)}
  @Suppress("UNCHECKED_CAST")(row("streaming.fec") as RowSpec.Pick<Any?>).change("on");run()
  val put=calls.last().third!!
  assertEquals(listOf("streaming.video","1824c6c6aa611756","streaming.fec","on"),listOf("section","revision","id","value").map{put.get(it)})
  assertEquals("on",prefs.map["fec"])
  assertEquals(listOf("streaming.fec"),kept)
 }

 @Test fun stale_reply_rereads_the_page(){
  pages.load("streaming");run()
  answer={m,_->if(m=="PUT")PanelReply(409,"""{"error":"page-stale"}""") else PanelReply(200,reply)}
  (row("appearance.reduced_motion") as RowSpec.Toggle).change(true);run()
  // Sent again after each read; a host whose page never settles is no host, and the value is kept here.
  assertEquals(listOf("GET","PUT","GET","PUT","GET","PUT"),calls.map{it.first})
  assertEquals(listOf("appearance.reduced_motion"),kept)
  assertEquals(true,prefs.map["reduced_motion"])
 }

 @Test fun no_host_uses_the_cached_description(){
  cache.save("phone:streaming:en",reply)
  online=emptyList()
  pages.load("streaming");run()
  assertTrue(calls.isEmpty())
  // This device's own values are drawn, and an offered value is kept at once.
  prefs.edit().putInt("bitrate_mbps",60).apply()
  val s=ClientSettings(prefs)
  val offline=DescribedSettings("phone",{_,_,_,_,_->null},{emptyList()},cache,s,{JSONObject()},{null},{work.addLast(it)},{it()})
  offline.load("streaming");run()
  val bitrate=offline.groups("streaming")!!.flatMap{it.all}.single{it.key=="streaming.bitrate"} as RowSpec.Slider
  assertEquals(60,bitrate.value)
  bitrate.change(90)
  assertEquals(90,prefs.map["bitrate_mbps"])
  assertEquals(90,(offline.groups("streaming")!!.flatMap{it.all}.single{it.key=="streaming.bitrate"} as RowSpec.Slider).value)
 }
 @Test fun bundled_pages_draw_before_any_host_answered(){
  val bundle=generateSequence(File(System.getProperty("user.dir")).absoluteFile){it.parentFile}
   .map{File(it,"apps/android/core/src/main/assets/settings/phone.json")}.first{it.isFile}.readText()
  val first=DescribedSettings("phone",{_,_,_,_,_->null},{emptyList()},cache,settings,{JSONObject()},{bundledPage(bundle,it)},{work.addLast(it)},{it()})
  first.load("stats");run()
  val keys=first.groups("stats")!!.flatMap{it.all}.map{it.key}
  assertEquals(listOf("streaming.stats_bar","streaming.stats_overlay","app.picture_in_picture"),keys)
  assertNull(bundledPage(bundle,"hosting"))
 }

 private fun slider(id:String)=row(id) as RowSpec.Slider
 private fun puts()=calls.filter{it.first=="PUT"}.map{it.third!!}
 /** The host's answer to a write: the page again, and the value for this device to keep. */
 private fun accepted(b:JSONObject?)=PanelReply(200,JSONObject().put("host","Den").put("store","device").put("value",b!!.get("value")).put("page",JSONObject(page)).toString())

 @Test fun an_older_host_draws_and_keeps_this_devices_values(){
  // It refuses the route itself, in words that are none of the route's codes.
  answer={_,_->PanelReply(400,"""{"error":"invalid feature request"}""")}
  cache.save("phone:streaming:en",reply)
  settings.changeBitrateMbps(60)
  pages.load("streaming");run()
  assertEquals(60,slider("streaming.bitrate").value)
  slider("streaming.bitrate").change(90);run()
  assertEquals(90,prefs.map["bitrate_mbps"])
  assertEquals(90,slider("streaming.bitrate").value)
  assertEquals(listOf("streaming.bitrate"),kept)
 }

 @Test fun a_write_nobody_answers_is_kept_here(){
  pages.load("streaming");run()
  answer={_,_->null}
  slider("streaming.bitrate").change(90)
  assertEquals("drawn while it is sent",90,slider("streaming.bitrate").value)
  run()
  assertEquals(90,prefs.map["bitrate_mbps"])
  // The host that did not answer is not waited for again until the page is read again.
  val asked=calls.size
  slider("streaming.bitrate").change(120)
  assertEquals(120,prefs.map["bitrate_mbps"]);assertEquals(asked,calls.size)
 }

 @Test fun the_next_online_host_serves_when_the_first_cannot(){
  online=listOf("old" to "Old","den" to "Den")
  val asked=mutableListOf<String>()
  val two=DescribedSettings("phone",{h,m,_,b,_->asked+="$m $h";if(h=="old")PanelReply(400,"""{"error":"invalid feature request"}""") else if(m=="PUT")accepted(b) else PanelReply(200,reply)},
   {online},cache,settings,{JSONObject()},{null},{work.addLast(it)},{it()})
  two.load("streaming");run()
  assertEquals("Den",two.host)
  (two.groups("streaming")!!.flatMap{it.all}.single{it.key=="streaming.bitrate"} as RowSpec.Slider).change(90);run()
  assertEquals(listOf("GET old","GET den","PUT den"),asked)
  assertEquals(90,prefs.map["bitrate_mbps"])
 }

 @Test fun overlapping_writes_go_one_at_a_time_and_the_last_value_stays(){
  pages.load("streaming");run()
  answer={m,b->if(m=="PUT")accepted(b) else PanelReply(200,reply)}
  slider("streaming.bitrate").change(45)
  assertEquals("one write in flight",1,work.size)
  // A held D-pad moves on from the value just chosen, not the one the host last served.
  assertEquals(45,slider("streaming.bitrate").value)
  slider("streaming.bitrate").change(60);slider("streaming.bitrate").change(90)
  (row("appearance.reduced_motion") as RowSpec.Toggle).change(true)
  assertEquals("still one",1,work.size)
  assertEquals(90,slider("streaming.bitrate").value)
  run()
  assertEquals(listOf("streaming.bitrate" to 45,"streaming.bitrate" to 90,"appearance.reduced_motion" to true),puts().map{it.getString("id") to it.get("value")})
  // Each body is built when it is sent: the second carries what the first one kept.
  assertEquals(45,puts()[1].getJSONObject("deviceValues").getInt("streaming.bitrate"))
  assertEquals(90,prefs.map["bitrate_mbps"]);assertEquals(true,prefs.map["reduced_motion"])
 }

 @Test fun a_late_read_does_not_undo_a_write(){
  // Two reads and a write asked for at once: replies are taken in the order they were asked.
  pages.load("streaming");pages.load("streaming")
  cache.save("phone:streaming:en",reply)
  answer={m,b->if(m=="PUT")accepted(b) else PanelReply(200,reply)}
  slider("streaming.bitrate").change(90)
  assertEquals(1,work.size)
  run()
  assertEquals("PUT",calls.last().first)
  assertEquals(90,slider("streaming.bitrate").value);assertEquals(90,prefs.map["bitrate_mbps"])
 }

 @Test fun a_stale_write_is_sent_again_on_the_new_revision(){
  pages.load("streaming");run()
  val fresh=reply.replace("1824c6c6aa611756","00000000000000aa")
  answer={m,b->when{m=="GET"->PanelReply(200,fresh);b!!.getString("revision")=="00000000000000aa"->accepted(b);else->PanelReply(409,"""{"error":"page-stale"}""")}}
  slider("streaming.bitrate").change(90);run()
  assertEquals(listOf("GET","PUT","GET","PUT"),calls.map{it.first})
  assertEquals(90,prefs.map["bitrate_mbps"])
 }

 @Test fun the_automatic_switch_wins_over_a_bitrate_still_being_sent(){
  pages.load("streaming");run()
  answer={m,b->if(m=="PUT")accepted(b) else PanelReply(200,reply)}
  slider("streaming.bitrate").change(90)
  settings.changeAutoBitrate(true);pages.changed("streaming","streaming.bitrate");run()
  assertEquals(0,prefs.map["bitrate_mbps"])
 }

 @Test fun another_language_never_draws_the_page_of_the_last_one(){
  val arabic=reply.replace("Reduce motion","تقليل الحركة")
  answer={_,b->PanelReply(200,if(b!!.getString("locale")=="ar")arabic else reply)}
  fun title()=row("appearance.reduced_motion").info.title
  try{
   pages.load("streaming");run()
   assertEquals("Reduce motion",title())
   // A read sent in English answers after the change to Arabic.
   pages.load("streaming")
   val late=work.removeFirst()
   AppLanguage.tag="ar"
   assertNull("no English page in Arabic",pages.groups("streaming"))
   pages.load("streaming");late();run()
   assertEquals("تقليل الحركة",title())
   assertEquals(arabic,cache.load("phone:streaming:ar"));assertEquals(reply,cache.load("phone:streaming:en"))
   AppLanguage.tag="en"
   assertEquals("Reduce motion",title())
  }finally{AppLanguage.tag="en"}
 }

 @Test fun a_value_the_page_does_not_list_shows_as_itself(){
  settings.changeExactResolution("2400x1080")
  val body="""{"host":"Den","page":{"revision":"r","sections":[{"id":"d","surface":"panel","revision":"r","items":[
   {"id":"display.resolution","kind":"choice","label":"Resolution","scope":"device","default":"current","value":"current","options":[{"value":"1280x720","label":"1280 × 720"},{"value":"current","label":"Current"}]},
   {"id":"display.fps","kind":"choice","label":"Frame rate","scope":"device","default":"60","value":"60","options":[{"value":"30","label":"30"},{"value":"60","label":"60"}]}]}]}}"""
  answer={_,_->PanelReply(200,body)}
  settings.changeFps(75)
  pages.load("streaming");run()
  assertEquals("2400 × 1080",(row("display.resolution") as RowSpec.Pick<*>).unlisted)
  assertEquals("75",(row("display.fps") as RowSpec.Pick<*>).unlisted)
  settings.changeFps(30)
  assertNull((row("display.fps") as RowSpec.Pick<*>).unlisted)
 }

 @Test fun a_host_that_says_not_paired_is_no_host(){
  online=listOf("old" to "Old","den" to "Den")
  val asked=mutableListOf<String>()
  var den=true
  val two=DescribedSettings("phone",{h,m,_,b,_->asked+="$m $h";if(h=="old"||!den)PanelReply(403,"""{"error":"not-paired"}""") else if(m=="PUT")accepted(b) else PanelReply(200,reply)},
   {online},cache,settings,{JSONObject()},{null},{work.addLast(it)},{it()})
  fun bitrate()=two.groups("streaming")!!.flatMap{it.all}.single{it.key=="streaming.bitrate"} as RowSpec.Slider
  two.load("streaming");run()
  assertEquals(listOf("GET old","GET den"),asked)
  den=false
  bitrate().change(90);run()
  assertEquals(90,prefs.map["bitrate_mbps"])
 }

 @Test fun only_a_refused_value_is_dropped_never_one_a_host_had_trouble_with(){
  for((code,dropped) in listOf("value-invalid" to true,"item-unknown" to true,"owner-only" to true,
   "not-paired" to false,"not-found" to false,"bad-body" to false,"body-too-large" to false,"method-not-allowed" to false,"internal" to false,"page-stale" to false)){
   settings.changeBitrateMbps(45)
   answer={m,_->if(m=="PUT")PanelReply(400,"""{"error":"$code"}""") else PanelReply(200,reply)}
   pages.load("streaming");run()
   slider("streaming.bitrate").change(90);run()
   assertEquals(code,if(dropped)45 else 90,prefs.map["bitrate_mbps"])
   assertEquals(code,if(dropped)45 else 90,slider("streaming.bitrate").value)
  }
 }

 @Test fun a_change_is_kept_before_the_host_answers(){
  pages.load("streaming");run()
  answer={m,b->if(m=="PUT")accepted(b) else PanelReply(200,reply)}
  settings.changeBitrateMbps(45)
  slider("streaming.bitrate").change(90)
  // Still waiting: a stream started now, or the app closed now, has the new value.
  assertEquals(1,work.size);assertEquals(90,prefs.map["bitrate_mbps"]);assertEquals(listOf("streaming.bitrate"),kept)
  run()
  // The host's revision covers the values it is sent, so the write goes with the value it is to replace.
  assertEquals(45,puts().single().getJSONObject("deviceValues").getInt("streaming.bitrate"))
  assertEquals("applied once",listOf("streaming.bitrate"),kept)
 }

 @Test fun a_value_the_host_corrects_is_kept_as_it_came_back(){
  pages.load("streaming");run()
  answer={m,b->if(m=="PUT")accepted(JSONObject(b!!.toString()).put("value",60)) else PanelReply(200,reply)}
  slider("streaming.bitrate").change(90);run()
  assertEquals(60,prefs.map["bitrate_mbps"]);assertEquals(60,slider("streaming.bitrate").value)
 }

 @Test fun a_refused_change_says_so_on_its_row_until_it_is_changed_again(){
  pages.load("streaming");run()
  for(code in listOf("value-invalid","item-unknown","owner-only")){
   settings.changeBitrateMbps(45)
   answer={m,_->if(m=="PUT")PanelReply(400,"""{"error":"$code"}""") else PanelReply(200,reply)}
   slider("streaming.bitrate").change(90);run()
   assertEquals(code,45,prefs.map["bitrate_mbps"])
   assertEquals(code,"The host refused this change",slider("streaming.bitrate").failed)
   assertNull(row("appearance.reduced_motion").failed)
   answer={m,b->if(m=="PUT")accepted(b) else PanelReply(200,reply)}
   slider("streaming.bitrate").change(60)
   assertNull(slider("streaming.bitrate").failed)
   run();assertNull(slider("streaming.bitrate").failed)
  }
 }

 @Test fun a_refusal_puts_back_the_last_value_the_host_took(){
  pages.load("streaming");run()
  settings.changeBitrateMbps(20)
  answer={m,b->if(m!="PUT")PanelReply(200,reply) else if(b!!.getInt("value")==90)PanelReply(400,"""{"error":"value-invalid"}""") else accepted(b)}
  slider("streaming.bitrate").change(45);slider("streaming.bitrate").change(90)
  assertEquals(90,prefs.map["bitrate_mbps"])
  run()
  assertEquals(45,prefs.map["bitrate_mbps"])
  // The first refused, the second taken: the newer value stays, with nothing said on its row.
  slider("streaming.bitrate").change(90);slider("streaming.bitrate").change(60);run()
  assertEquals(60,prefs.map["bitrate_mbps"]);assertNull(slider("streaming.bitrate").failed)
 }

 @Test fun a_refusal_puts_back_a_value_the_registry_has_no_word_for(){
  val body="""{"host":"Den","page":{"revision":"r","sections":[{"id":"d","surface":"panel","revision":"r","items":[
   {"id":"display.resolution","kind":"choice","label":"Resolution","scope":"device","value":"current","options":[{"value":"1280x720","label":"1280 × 720"},{"value":"current","label":"Current"}]},
   {"id":"display.fps","kind":"choice","label":"Frame rate","scope":"device","value":"60","options":[{"value":"30","label":"30"},{"value":"60","label":"60"}]}]}]}}"""
  answer={m,_->if(m=="PUT")PanelReply(400,"""{"error":"value-invalid"}""") else PanelReply(200,body)}
  settings.changeExactResolution("auto")
  pages.load("streaming");run()
  @Suppress("UNCHECKED_CAST")(row("display.resolution") as RowSpec.Pick<Any?>).change("1280x720")
  @Suppress("UNCHECKED_CAST")(row("display.fps") as RowSpec.Pick<Any?>).change("30")
  assertEquals(720,settings.resolution);assertEquals(30,settings.fps)
  run()
  assertTrue(settings.followGame);assertEquals(0,settings.fps)
 }

 @Test fun a_refusal_never_undoes_a_value_changed_elsewhere_meanwhile(){
  pages.load("streaming");run()
  for(refused in listOf(true,false)){
   answer={m,b->if(m!="PUT")PanelReply(200,reply) else if(refused)PanelReply(400,"""{"error":"value-invalid"}""") else accepted(b)}
   settings.changeBitrateMbps(20)
   slider("streaming.bitrate").change(90)
   // The play overlay sets it while the host is still asked.
   settings.changeBitrateMbps(30);run()
   assertEquals(30,prefs.map["bitrate_mbps"]);assertEquals(30,slider("streaming.bitrate").value)
  }
 }

 @Test fun an_empty_or_broken_page_never_takes_the_place_of_a_good_one(){
  cache.save("phone:streaming:en",reply)
  val good=JSONObject(page).getJSONArray("sections").getJSONObject(0)
  for(bad in listOf("{}","""{"sections":null}""","""{"sections":[]}""","""{"sections":[null]}""","""{"sections":[$good,null]}""",
   """{"sections":[{"id":"s","surface":"panel","revision":"r","items":[]}]}""","""{"sections":[{"id":"s","surface":"panel","revision":"r","items":[null]}]}""")){
   answer={_,_->PanelReply(200,"""{"host":"Den","page":$bad}""")}
   pages.load("streaming");run()
   assertEquals(bad,reply,cache.load("phone:streaming:en"))
   assertEquals(bad,"streaming.bitrate",row("streaming.bitrate").key)
   // Nor as the answer to a write: that host is no host, and the change stays here.
   settings.changeBitrateMbps(45);slider("streaming.bitrate").change(90);run()
   assertEquals(bad,90,prefs.map["bitrate_mbps"])
  }
 }

 @Test fun an_empty_page_an_earlier_build_cached_gives_way_to_the_bundled_one(){
  cache.save("phone:streaming:en","""{"host":"Den","page":{}}""")
  val first=DescribedSettings("phone",{_,_,_,_,_->null},{emptyList()},cache,settings,{JSONObject()},{page},{work.addLast(it)},{it()})
  assertTrue(first.groups("streaming")!!.flatMap{it.all}.any{it.key=="streaming.bitrate"})
 }
}
