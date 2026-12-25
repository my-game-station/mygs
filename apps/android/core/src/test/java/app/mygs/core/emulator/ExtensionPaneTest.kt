package app.mygs.core.emulator

import app.mygs.core.panel.*
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ExtensionPaneTest {
 private val emulator=ExtensionEntry("kytyps5","KytyPS5","1","Ready")

 private class Host {
  val waiting=ArrayDeque<()->Unit>()
  val paths=mutableListOf<String>()
  val puts=mutableListOf<String>()
  val paused=mutableListOf<()->Unit>()
  var lists:(String)->String={"""{"extensions":[{"id":"kytyps5","name":"KytyPS5","status":"ready"}]}"""}
  var scale=1L
  var enabled=false
  var revision=1
  fun page()="""{"revision":"p$revision","sections":[
   {"id":"picture","surface":"panel","revision":"s$revision","items":[
    {"id":"scale","kind":"slider","label":"Scale","scope":"device","value":$scale},
    {"id":"vsync","kind":"switch","label":"Sync","scope":"device","value":$enabled}
   ]}]}"""
  val pane=ExtensionPane({host,method,path,body,_->
   paths+="$method $path"
   when {
    path=="/mygs/v1/extensions"->PanelReply(200,lists(host))
    method=="GET"->PanelReply(200,page())
    else->{
     val v=body!!.getJSONObject("values")
     puts+=v.toString()
     assertEquals("s$revision",body.getString("revision"))
     if(v.has("scale"))scale=v.getLong("scale")
     if(v.has("vsync"))enabled=v.getBoolean("vsync")
     revision++
     PanelReply(200,page())
    }
   }
  },{waiting.addLast(it)},{it()},{error("Request refused")},{_,run->paused+=run})
  fun answer(){waiting.removeFirst()()}
  fun change(id:String,value:Any) {
   val section=pane.page!!.sections.single()
   pane.change(pane.open!!.target,section,section.items.first{it.id==id},value)
  }
  fun shown(id:String)=pane.page!!.sections.single().items.first{it.id==id}.value
 }

 @Test fun an_extension_page_left_before_the_host_answered_does_not_open(){
  val h=Host();var opened=0
  h.pane.show("h",emulator){opened++};h.pane.close();h.answer()
  assertEquals(null,h.pane.open);assertEquals(null,h.pane.note);assertEquals(0,opened)
  h.pane.show("h",emulator){opened++};h.pane.show("h",emulator.copy(id="other")){opened++}
  h.waiting.removeLast()();h.answer()
  assertEquals("other",h.pane.open!!.extension.id);assertEquals(1,opened)
 }

 @Test fun a_reload_hands_over_the_new_lists_before_the_rows_change(){
  val h=Host();var seen:Pair<Set<String>,Set<String>>?=null
  h.pane.load(listOf("h")){got->seen=got.keys to h.pane.lists.keys};h.answer()
  assertEquals(setOf("h") to emptySet<String>(),seen);assertTrue(h.pane.loaded)
  val lists=h.pane.lists
  assertEquals(listOf("kytyps5"),lists.getValue("h").map{it.id})
  assertFalse(extensionRowGone(extensionRow("h","kytyps5"),lists))
  assertTrue(extensionRowGone(extensionRow("gone","kytyps5"),lists))
  assertTrue(extensionRowGone(extensionRow("h","kytyps5"),emptyMap()))
  assertFalse(extensionRowGone("extensions",emptyMap())||extensionRowGone("streaming:codec",emptyMap())||extensionRowGone(null,emptyMap()))
 }

 @Test fun an_older_load_that_answers_last_is_dropped(){
  val h=Host()
  h.lists={host->"""{"extensions":[{"id":"$host-extension","name":"E","status":"ready"}]}"""}
  var before=0
  h.pane.load(listOf("a","b")){before++};h.pane.load(listOf("a")){before++}
  h.waiting.removeLast()();h.answer()
  assertEquals(setOf("a"),h.pane.lists.keys);assertEquals(1,before)
 }

 @Test fun a_pending_slider_survives_another_save_and_only_sends_the_final_value(){
  val h=Host();h.pane.show("h",emulator){};h.answer()
  h.change("scale",6L);h.change("scale",7L)
  assertTrue(h.waiting.isEmpty());assertEquals(7L,h.shown("scale"))
  h.change("vsync",true);h.answer()
  assertEquals(7L,h.shown("scale"))
  h.paused.forEach{it()}
  assertEquals(1,h.waiting.size)
  h.answer()
  assertEquals(listOf("""{"vsync":true}""","""{"scale":7}"""),h.puts)
  assertEquals(7L,h.shown("scale"));assertEquals(true,h.shown("vsync"));assertEquals(null,h.pane.note)
 }

 @Test fun an_extension_page_reads_and_writes_only_page_routes(){
  val h=Host()
  h.pane.load(listOf("h"));h.answer()
  h.pane.show("h",emulator){};h.answer()
  h.change("vsync",true);h.answer()
  assertEquals(listOf("GET /mygs/v1/extensions","GET /mygs/v1/extensions/kytyps5/page","PUT /mygs/v1/extensions/kytyps5/values"),h.paths)
 }

 @Test fun only_this_devices_own_values_are_editable_on_an_extension_page(){
  val page=parsePage("""{"revision":"p","sections":[{"id":"s","surface":"panel","revision":"r","items":[
   {"id":"d","kind":"switch","label":"D","scope":"device","value":true},
   {"id":"g","kind":"switch","label":"G","scope":"game","value":true},
   {"id":"i","kind":"info","label":"I","text":"t"}]}]}""")
  val (d,g,i)=page.sections.single().items
  assertNull(extensionItemLock(d,online=true))
  assertEquals("Read only",extensionItemLock(g,online=true))
  assertNull(extensionItemLock(i,online=true))
  assertEquals("The host is offline",extensionItemLock(d,online=false))
 }
 @Test fun an_extensions_badge_key_is_read_when_valid(){
  val list=parseExtensions("""{"extensions":[{"id":"a","badge":"0123456789abcdef"},{"id":"b","badge":"nope"},{"id":"c"}]}""")
  assertEquals(listOf("0123456789abcdef","",""),list.map{it.badge})
 }
}
