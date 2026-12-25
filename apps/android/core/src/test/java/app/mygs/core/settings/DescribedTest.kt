package app.mygs.core.settings

import app.mygs.core.panel.parsePage
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/** The served Settings fixture of core/page (host-described UI stage 1) drawn as the shared rows. */
class DescribedTest {
 private val body=generateSequence(File(System.getProperty("user.dir")).absoluteFile){it.parentFile}
  .map{File(it,"core/page/tests/fixtures/settings-served.json")}.first{it.isFile}.readText()
 private val page=parsePage(body)
 private val writes=mutableListOf<DescribedWrite>()
 private val groups=describedGroups(page,"Den"){writes+=it}
 private fun row(id:String)=groups.flatMap{it.all}.single{it.key==id}

 @Test fun every_fixture_item_becomes_one_row(){
  val ids=JSONObject(body).getJSONArray("sections").let{s->(0 until s.length()).flatMap{i->s.getJSONObject(i).getJSONArray("items").let{a->(0 until a.length()).map{a.getJSONObject(it).getString("id")}}}}
  assertEquals(ids,groups.flatMap{it.all}.map{it.key})
  assertEquals(page.sections.map{it.id},groups.map{it.id})
  // Advanced rows go on their group's Advanced page.
  assertEquals(listOf("hosting.internet_play","hosting.public_address"),groups.single{it.id=="hosting.connection"}.advanced.map{it.key})
 }

 @Test fun locked_row_reads_do_this_on_host_and_has_no_value(){
  val path=row("storage.default_location") as RowSpec.Locked
  assertEquals("Do this on Den",path.line)
  assertEquals("Game locations",path.info.title)
  // A host-only kind is locked even when it arrives with its value.
  val list=row("compatibility.custom_runtimes") as RowSpec.Locked
  assertEquals("Do this on Den",list.line)
  assertTrue(groups.flatMap{it.all}.none{it is RowSpec.Locked&&it.line.contains("/")})
 }

 @Test fun locked_choice_is_not_offered(){
  @Suppress("UNCHECKED_CAST") val fec=row("streaming.fec") as RowSpec.Pick<Any?>
  assertEquals(listOf("adaptive","on"),fec.choices.map{it.value})
  // A value only the host may choose reads "On <host>".
  val chosen=JSONObject(body).apply{getJSONArray("sections").getJSONObject(2).getJSONArray("items").getJSONObject(1).put("value","off")}
  val line=(describedGroups(parsePage(chosen.toString()),"Den"){}.flatMap{it.all}.single{it.key=="streaming.fec"} as RowSpec.Locked).line
  assertEquals("On Den",line)
 }

 @Test fun unknown_kind_reads_open_on_host(){
  assertEquals("Open on Den",(row("display.colour_profile") as RowSpec.Locked).line)
 }

 @Test fun a_write_carries_section_revision_and_offered_value(){
  (row("appearance.reduced_motion") as RowSpec.Toggle).change(true)
  @Suppress("UNCHECKED_CAST") (row("streaming.fec") as RowSpec.Pick<Any?>).change("on")
  val bitrate=row("streaming.bitrate") as RowSpec.Slider
  bitrate.change(bitrate.range.step(bitrate.value,true)!!)
  assertEquals("Automatic",bitrate.format(0))
  assertNull((row("downloads.parallel") as RowSpec.Entry).save(listOf("4")))
  assertEquals(0,(row("downloads.parallel") as RowSpec.Entry).save(listOf("four"))?.first)
  assertEquals(listOf(
   DescribedWrite("appearance.look","5f555fb3a20d864a","appearance.reduced_motion",true),
   DescribedWrite("streaming.video","1824c6c6aa611756","streaming.fec","on"),
   DescribedWrite("streaming.video","1824c6c6aa611756","streaming.bitrate",45),
   DescribedWrite("downloads.downloads","5ba487f83a3581f2","downloads.parallel",4L),
  ),writes)
  // A row's facts and the info text come from the description.
  assertEquals(listOf("Host encoder" to "HEVC","This device" to "H.264, HEVC"),row("streaming.video_codec").info.facts.take(2))
  assertEquals("192.168.1.20",(row("hosting.address") as RowSpec.Link).value)
 }

 @Test fun stale_reply_rereads_the_page(){
  assertEquals(DescribedReply.Stale,describedReply(409,"""{"error":"page-stale"}"""))
  assertEquals(DescribedReply.Refused("owner-only"),describedReply(403,"""{"error":"owner-only"}"""))
  val updated=describedReply(200,"""{"ok":true,"page":$body,"store":"device","value":true}""") as DescribedReply.Updated
  assertEquals("device",updated.store)
  assertEquals(true,updated.value)
  assertEquals(page.revision,updated.page.revision)
 }

 @Test fun cache_returns_the_last_served_body(){
  val cache=DescribedCache(FakePrefs())
  assertNull(cache.load("phone"))
  cache.save("phone","a");cache.save("phone",body);cache.save("tv","b")
  assertEquals(body,cache.load("phone"))
  assertEquals("b",cache.load("tv"))
 }

 @Test fun the_info_column_says_the_default_and_when_it_applies(){
  fun facts(id:String)=row(id).info.facts
  assertEquals(listOf("Default" to "Off","Takes effect" to "Now"),facts("appearance.reduced_motion"))
  assertEquals(listOf("Default" to "Adaptive","Takes effect" to "Next play or resume"),facts("streaming.fec"))
  val one=parsePage("""{"revision":"r","sections":[{"id":"s","surface":"panel","revision":"r","items":[
   {"id":"a","kind":"slider","label":"A","scope":"device","min":0,"max":100,"step":5,"unit":"%","default":80,"value":10,"restart":"live"},
   {"id":"b","kind":"choice","label":"B","scope":"device","default":"60","value":60,"options":[{"value":"60","label":"60 fps"}],"facts":[{"label":"This phone","value":"Up to 120"}],"restart":"next_launch"},
   {"id":"c","kind":"slider","label":"C","scope":"device","min":5,"max":360,"unit":"Mbps","default":0,"value":45,"restart":"reconnect"}]}]}""")
  val rows=describedGroups(one,"Den"){}.flatMap{it.all}.associate{it.key to it.info.facts}
  assertEquals(listOf("Default" to "80%","Range" to "0 to 100%","Takes effect" to "Now"),rows["a"])
  assertEquals(listOf("This phone" to "Up to 120","Default" to "60 fps","Takes effect" to "Next launch"),rows["b"])
  // A default the row itself cannot show (Automatic bitrate's 0) is left to its switch.
  assertEquals(listOf("Range" to "5 to 360 Mbps","Takes effect" to "Next play or resume"),rows["c"])
 }
}
