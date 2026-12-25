package app.mygs.core.stream

import app.mygs.core.library.Game
import app.mygs.core.panel.*
import app.mygs.core.settings.*
import app.mygs.receiver.DecodeSupport
import app.mygs.receiver.FeatureResponse
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

private fun reply(status:Int,body:String)=FeatureResponse.decode(
 ("""{"request_id":1,"status":$status,"length":${body.toByteArray().size},"content_type":"application/json","etag":null}"""+"\n"+body).toByteArray(),1)

/** the game panel and the play overlay pick a game's controller layout on its host; editing is on the desktop. */
class LayoutRowTest {
 private val sup=DecodeSupport(listOf("h264"),3840,2160,120,true,null)
 private val copy=Game("a","1".repeat(64),"Portal 2","name:portal 2",true,true,false,"steam",false,"620")
 private val path="/mygs/v1/games/${copy.id}/controller-layouts"

 private class Host {
  val active=mutableMapOf<String,String>();var refuse=false;var missing=false;var live="applied"
  val calls=mutableListOf<String>();var sent:Pair<String,Any?>?=null
  /** Runs once while the next read is on its way. */
  var duringRead:(()->Unit)?=null
  fun call(hostId:String,method:String,path:String,body:JSONObject?):FeatureResponse?{
   calls+="$method $path";if(body!=null)sent=body.getString("choice") to body.opt("layout_id")
   if(missing)return reply(404,"""{"error":{"code":"invalid-request"}}""")
   if(refuse)return reply(403,"""{"ok":false,"error":{"category":"unsupported","code":"device-not-allowed"}}""")
   val choices=JSONObject(active as Map<*,*>).toString()
   if(method=="GET")duringRead?.let{duringRead=null;it()}
   if(method=="PUT"){
    val c=body!!.getString("choice")
    if(!body.isNull("layout_id")&&body.getString("layout_id") !in setOf("custom","keys"))return reply(404,"""{"ok":false,"error":{"category":"not_found","code":"item-unknown"}}""")
    if(body.optBoolean("only"))active.clear()
    if(body.isNull("layout_id"))active.remove(c) else active[c]=body.getString("layout_id")
   }
   val layouts="""[{"id":"custom","name":"Custom"},{"id":"keys","name":"Keys"}]"""
   val now=if(method=="PUT")JSONObject(active as Map<*,*>).toString() else choices
   return reply(200,"""{"version":1,"layouts":$layouts,"active":$now,"templates":[],"live":"$live"}""")
  }
 }
 private fun values(host:Host,run:(()->Unit)->Unit={it()})=HostGameValues(GameStreamSettings(FakePrefs(),FakePrefs()),host::call,run,{60})

 @Test fun the_row_lists_default_then_the_games_layouts_and_selects_one_on_the_host(){
  val host=Host();val v=values(host)
  val s=ClientSettings(FakePrefs());val player=TestPlayer(s).playing()
  assertNull(v.layoutChoice(copy))
  assertTrue(playRows(PlayTab.CONTROLS,PlayContext(player,s,sup,layout=v.layoutChoice(copy))).none{it.key==LAYOUT_ROW})
  v.readLayouts(copy)
  assertEquals(listOf("GET $path"),host.calls)
  val row=playRows(PlayTab.CONTROLS,PlayContext(player,s,sup,layout=v.layoutChoice(copy))).single{it.key==LAYOUT_ROW}
  val pick=row.spec as RowSpec.Pick<*>
  assertEquals("Layout",row.title)
  assertEquals(listOf("Default","Custom","Keys"),pick.choices.map{it.label})
  assertEquals("",pick.value);assertEquals(Applies.NOW,row.applies);assertTrue(row.game)
  @Suppress("UNCHECKED_CAST")(pick as RowSpec.Pick<Any?>).change("keys")
  assertEquals("PUT $path/active",host.calls.last());assertEquals("default" to "keys",host.sent)
  assertEquals("keys",v.layouts(copy)?.active)
  // Default clears the choice.
  v.changeLayout(copy,null)
  assertEquals("PUT $path/active",host.calls.last());assertEquals("default" to JSONObject.NULL,host.sent)
  assertNull(v.layouts(copy)?.active)
  // A refusal puts the old choice back and says why on the row.
  host.refuse=true;v.changeLayout(copy,"custom")
  assertNull(v.layouts(copy)?.active)
  assertEquals("Not allowed on this device",v.layouts(copy)?.note)
  assertEquals("Not allowed on this device",playRows(PlayTab.CONTROLS,PlayContext(player,s,sup,layout=v.layoutChoice(copy))).single{it.key==LAYOUT_ROW}.note)
 }

 @Test fun a_pick_is_for_every_pad_and_says_when_it_waits_for_the_next_launch(){
  val host=Host();host.active["default"]="custom";host.active["xbox"]="keys";val v=values(host)
  v.readLayouts(copy)
  assertTrue(v.layoutChanged(copy));assertEquals(setOf("xbox"),v.layouts(copy)?.others)
  host.live="failed"
  v.changeLayout(copy,"keys")
  // The Xbox pad's own choice goes in the same write, so the pick is what every pad plays with.
  assertEquals(listOf("GET $path","PUT $path/active"),host.calls)
  assertEquals(mapOf("default" to "keys"),host.active)
  assertEquals("keys",v.layouts(copy)?.active);assertTrue(v.layouts(copy)!!.others.isEmpty())
  assertEquals("Applies next launch",v.layouts(copy)?.note)
  // Reopening the overlay reads the same selection and keeps the note.
  v.readLayouts(copy);assertEquals("Applies next launch",v.layouts(copy)?.note)
  // The next run of the game played with it: the note ends there.
  v.readLayouts(copy.copy(lastPlayed=1));assertNull(v.layouts(copy)?.note)
  v.changeLayout(copy,"keys");assertEquals("Applies next launch",v.layouts(copy)?.note)
  // A different selection on the host clears it.
  host.active["xbox"]="custom";v.readLayouts(copy);assertNull(v.layouts(copy)?.note)
  host.active.remove("xbox")
  host.live="applied";v.changeLayout(copy,null)
  assertFalse(v.layoutChanged(copy));assertNull(v.layouts(copy)?.note)
 }

 @Test fun the_shown_layout_can_be_given_to_every_pad_again(){
  val host=Host();host.active["default"]="keys";host.active["xbox"]="custom";val v=values(host)
  v.readLayouts(copy)
  val s=ClientSettings(FakePrefs());val player=TestPlayer(s).playing()
  @Suppress("UNCHECKED_CAST")val pick=playRows(PlayTab.CONTROLS,PlayContext(player,s,sup,layout=v.layoutChoice(copy))).single{it.key==LAYOUT_ROW}.spec as RowSpec.Pick<Any?>
  assertTrue(pick.reselect)
  pick.change("keys")
  assertEquals(mapOf("default" to "keys"),host.active)
  assertFalse(playRows(PlayTab.CONTROLS,PlayContext(player,s,sup,layout=v.layoutChoice(copy))).single{it.key==LAYOUT_ROW}.spec.let{(it as RowSpec.Pick<*>).reselect})
 }

 @Test fun a_layout_gone_on_the_host_reads_the_host_again(){
  val host=Host();val v=values(host)
  v.readLayouts(copy)
  host.active["xbox"]="keys"
  v.changeLayout(copy,"gone")
  assertEquals(listOf("GET $path","PUT $path/active","GET $path"),host.calls)
  assertNull(v.layouts(copy)?.active);assertEquals(setOf("xbox"),v.layouts(copy)?.others)
  assertEquals("Not changed",v.layouts(copy)?.note)
 }

 @Test fun a_read_waits_behind_a_pick_on_its_way(){
  val host=Host();val queued=mutableListOf<()->Unit>();val v=values(host){queued+=it}
  v.readLayouts(copy)
  v.changeLayout(copy,"custom")
  // The pick has not run yet: a refresh now would show the old choice over it.
  v.readLayouts(copy)
  assertEquals(listOf("GET $path"),host.calls)
  assertEquals("custom",v.layouts(copy)?.active)
  queued.forEach{it()}
  assertEquals("custom",v.layouts(copy)?.active)
  v.readLayouts(copy)
  assertEquals(listOf("GET $path","PUT $path/active","GET $path"),host.calls)
 }

 @Test fun a_failed_pick_goes_back_to_what_the_host_said_not_to_a_pick_it_skipped(){
  val host=Host();val queued=mutableListOf<()->Unit>();val v=values(host){queued+=it}
  v.readLayouts(copy)
  v.changeLayout(copy,"custom");v.changeLayout(copy,"keys")
  host.refuse=true
  queued.forEach{it()}
  // Custom was never sent: the row shows the host's Default and can pick Custom again.
  assertEquals(listOf("GET $path","PUT $path/active","GET $path"),host.calls)
  assertNull(v.layouts(copy)?.active)
  assertEquals("Not allowed on this device",v.layouts(copy)?.note)
 }

 @Test fun a_read_that_a_pick_overtook_is_dropped(){
  val host=Host();val v=values(host)
  v.readLayouts(copy)
  // The pick is made while a read of the old choice is on its way.
  host.duringRead={v.changeLayout(copy,"custom")}
  v.readLayouts(copy)
  assertEquals("custom",host.active["default"])
  assertEquals("custom",v.layouts(copy)?.active)
 }

 @Test fun a_failed_pick_goes_back_to_a_read_it_overtook(){
  val host=Host();val queued=mutableListOf<()->Unit>();val v=values(host){queued+=it}
  v.readLayouts(copy)
  // The desktop picks Keys; Android reads it while the player picks Custom, then the host stops answering.
  host.active["default"]="keys"
  host.duringRead={v.changeLayout(copy,"custom")}
  v.readLayouts(copy)
  assertEquals("custom",v.layouts(copy)?.active)
  host.refuse=true
  queued.forEach{it()}
  assertEquals("keys",v.layouts(copy)?.active)
 }

 @Test fun a_host_without_layouts_shows_no_row_and_a_viewer_never_gets_one(){
  val host=Host().apply{missing=true};val v=values(host)
  v.readLayouts(copy)
  assertNull(v.layoutChoice(copy))
  val s=ClientSettings(FakePrefs())
  val choice=LayoutChoice(GameLayouts(listOf("custom" to "Custom"),"custom")){}
  assertTrue(gameSettingsRows(PlayTab.CONTROLS,PlayContext(TestPlayer(s),s,sup,layout=choice)).any{it.key==LAYOUT_ROW})
  val viewer=TestPlayer(s);viewer.relaunch={null};viewer.adopt(1,TestPlayer.HOST,JSONObject(TestPlayer.DISPLAY))
  viewer.phase=Phase.Starting(TestPlayer.TITLE,TestPlayer.GAME,"Resuming");viewer.startRequest(TestPlayer.GAME,JSONObject(TestPlayer.DISPLAY),null)
  viewer.phase=Phase.Asking(TestPlayer.TITLE,TestPlayer.GAME,"game-on-other-screen","Hades","TV","g","tv",viewers=true)
  viewer.watch()
  assertTrue(playRows(PlayContext(viewer,s,sup,layout=choice)).none{it.key==LAYOUT_ROW})
 }
}
