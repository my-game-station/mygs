package app.mygs.core.group

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.Executor

class GroupControllerTest {
 /** A native layer that records the calls and answers with [status]. */
 private class Fake:GroupNative {
  val calls=mutableListOf<String>()
  var status:JSONObject=status()
  override fun init(dir:String,name:String,kind:String)=status.toString().also{calls+="init"}
  var waited:()->Unit={}
  override fun wait(dir:String,seen:Long,timeoutMs:Long):String{if(timeoutMs>0){calls+="wait";waited()};return status.toString()}
  override fun nearby(dir:String)="""{"rows":[]}"""
  var asking:()->String={"""{"ok":true}"""}
  override fun ask(dir:String,target:String)=asking()
  override fun cancel(dir:String,request:String)=true.also{calls+="cancel $request"}
  override fun decide(dir:String,request:String,pick:Int,groupName:String?)="""{"ok":true}""".also{calls+="decide $request $pick"}
  override fun leave(dir:String)="{}"
  override fun remove(dir:String,device:String)="{}"
  override fun renameGroup(dir:String,name:String)="{}"
  override fun renameDevice(dir:String,name:String)="{}"
  override fun listenStart(dir:String,port:Int)=true.also{calls+="listenStart"}
  override fun listenStop(){calls+="listenStop"}
 }

 companion object {
  fun status(incoming:JSONArray=JSONArray())=JSONObject()
   .put("me",JSONObject().put("id","a".repeat(64)).put("name","TV").put("kind","tv"))
   .put("group",JSONObject.NULL).put("incoming",incoming).put("outgoing",JSONObject.NULL).put("version",1)
  fun request(group:String?)=JSONArray().put(JSONObject().put("request","r1").put("name","studybook").put("kind","computer")
   .put("choices",JSONArray(listOf(17,42,88))).put("expires_in",120).also{if(group!=null)it.put("group",group)})
 }

 private val now=Executor{it.run()}
 private fun controller(native:Fake)=GroupController(native,"/data/files","TV","tv",now,now,watch=Executor{},ticker=null)

 @Test fun background_stops_listener_and_cancels_invite(){
  val native=Fake().apply{status=status(request("Home"))}
  val c=controller(native)
  c.onForeground()
  c.refresh()
  assertTrue(c.screen is Screen.Invited)
  c.onBackground()
  assertTrue("listenStart" in native.calls&&"listenStop" in native.calls)
  assertEquals(Screen.Alone(),c.screen)
 }

 @Test fun pick_sends_value_and_reject_sends_minus_one(){
  val native=Fake().apply{status=status(request(null))}
  val c=controller(native)
  c.start()
  assertTrue(c.screen is Screen.Approving)
  native.status=status()
  c.pick(42,"Home")
  assertTrue("decide r1 42" in native.calls)
  native.status=status(request(null))
  c.refresh()
  c.pick(null)
  assertTrue("decide r1 -1" in native.calls)
 }
 @Test fun a_new_ask_drops_the_last_refusal_until_it_has_its_own(){
  val native=Fake();val c=controller(native)
  native.asking={"""{"ok":false,"error":"busy"}"""}
  c.ask("d")
  assertEquals("busy",(c.screen as Screen.Alone).refused)
  var during:String?="not asked"
  native.asking={during=(c.screen as Screen.Alone).refused;"""{"ok":false,"error":"busy"}"""}
  c.ask("d")
  assertEquals("nothing old shows while it asks",null,during)
  assertEquals("the same answer again","busy",(c.screen as Screen.Alone).refused)
 }

 @Test fun a_quick_switch_away_and_back_leaves_one_watch(){
  val native=Fake();val watches=ArrayDeque<Runnable>()
  val c=GroupController(native,"/data/files","TV","tv",now,now,watch=Executor{watches.addLast(it)},ticker=null)
  var told=0;c.onStatus={told++}
  c.onForeground()
  // The first watch waits in the native call while the app goes away and comes back.
  native.waited={native.waited={};c.onBackground();c.onForeground()}
  watches.removeFirst().run()
  assertEquals("it ended at its answer, unpublished",1,native.calls.count{it=="wait"});assertEquals(0,told);assertEquals(1,watches.size)
  // The second is the one that goes on.
  native.waited={if(native.calls.count{it=="wait"}==4)c.onBackground()}
  watches.removeFirst().run();assertEquals(4,native.calls.count{it=="wait"});assertTrue(told>=2)
 }

 @Test fun an_old_watch_still_hands_on_the_one_status_that_names_a_removal(){
  val native=Fake();val watches=ArrayDeque<Runnable>()
  val c=GroupController(native,"/data/files","TV","tv",now,now,watch=Executor{watches.addLast(it)},ticker=null)
  c.onForeground()
  native.waited={native.waited={};c.onBackground();c.onForeground();native.status=status().put("removed",true)}
  watches.removeFirst().run()
  assertEquals(Screen.Removed,c.screen)
  native.status=status();c.refresh();assertEquals(Screen.Removed,c.screen)
  c.dismiss();assertEquals(Screen.Alone(),c.screen)
 }
}
