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

/** a game's Virtual controller, one value on its host, in the game panel and the play overlay, never in Settings. */
class ControllerTypeRowTest {
 private val sup=DecodeSupport(listOf("h264"),3840,2160,120,true,null)
 private val copy=Game("a","1".repeat(64),"Portal 2","name:portal 2",true,true,false,"steam",false,"620")
 private val path="/mygs/v1/games/${copy.id}/game-values"

 private class Host {
  var pad="auto";var refuse=false
  val calls=mutableListOf<String>()
  fun call(hostId:String,method:String,path:String,body:JSONObject?):FeatureResponse?{
   calls+="$method $path ${body?:""}".trim()
   if(refuse)return reply(400,"""{"error":"invalid-value"}""")
   if(method=="PUT")pad=body!!.getJSONObject("values").let{if(it.isNull("input.virtual_pad"))"auto" else it.getString("input.virtual_pad")}
   return reply(200,JSONObject().put("values",JSONObject().put("input.virtual_pad",pad)).toString())
  }
 }
 private fun values(host:Host)=HostGameValues(GameStreamSettings(FakePrefs(),FakePrefs()),host::call,{it()},{60})

 @Test fun the_row_offers_five_choices_on_controls_and_changes_the_hosts_value(){
  val host=Host();val v=values(host)
  val s=ClientSettings(FakePrefs());val player=TestPlayer(s).playing()
  // Unknown until the host answered: no row.
  assertNull(v.padChoice(copy))
  assertTrue(playRows(PlayTab.CONTROLS,PlayContext(player,s,sup,pad=v.padChoice(copy))).none{it.key==PAD_ROW})
  v.readControllerType(copy)
  assertEquals(listOf("GET $path"),host.calls)
  val row=playRows(PlayTab.CONTROLS,PlayContext(player,s,sup,pad=v.padChoice(copy))).single{it.key==PAD_ROW}
  val pick=row.spec as RowSpec.Pick<*>
  assertEquals("Virtual controller",row.title)
  assertEquals(listOf("Automatic","Xbox","Xbox 360","DualSense","DualShock 4"),pick.choices.map{it.label})
  assertEquals("auto",pick.value);assertEquals(Applies.NOW,row.applies);assertTrue(row.game)
  // Picking a type sends exactly that value to the game's host, which switches the running game.
  @Suppress("UNCHECKED_CAST")(pick as RowSpec.Pick<Any?>).change("xbox")
  assertEquals("""PUT $path {"values":{"input.virtual_pad":"xbox"}}""",host.calls.last())
  assertEquals("xbox",v.controllerType(copy))
  assertTrue(v.controllerTypeChanged(copy))
  // Xbox 360 is a value of its own, read back as the host keeps it.
  @Suppress("UNCHECKED_CAST")(pick as RowSpec.Pick<Any?>).change("xbox_360")
  assertEquals("""PUT $path {"values":{"input.virtual_pad":"xbox_360"}}""",host.calls.last())
  assertEquals("xbox_360",v.controllerType(copy))
  @Suppress("UNCHECKED_CAST")(pick as RowSpec.Pick<Any?>).change("dualshock4")
  assertEquals("""PUT $path {"values":{"input.virtual_pad":"dualshock4"}}""",host.calls.last())
  assertEquals("dualshock4",v.controllerType(copy))
  @Suppress("UNCHECKED_CAST")(pick as RowSpec.Pick<Any?>).change("xbox")
  // A refusal puts the old value back.
  host.refuse=true;v.changeControllerType(copy,"dualsense")
  assertEquals("xbox",v.controllerType(copy))
  // Reset sends null: the host puts Automatic back.
  host.refuse=false;v.changeControllerType(copy,null)
  assertEquals("""PUT $path {"values":{"input.virtual_pad":null}}""",host.calls.last())
  assertEquals("auto",v.controllerType(copy));assertFalse(v.controllerTypeChanged(copy))
 }

 @Test fun the_game_panel_shows_it_and_a_watcher_does_not(){
  val s=ClientSettings(FakePrefs());val pad=PadChoice("dualsense"){}
  val more=PlayContext(TestPlayer(s),s,sup,pad=pad)
  assertTrue(gameSettingsRows(PlayTab.CONTROLS,more).any{it.key==PAD_ROW})
  assertTrue(PlayTab.CONTROLS in gameSettingsTabs(more))
  val viewer=TestPlayer(s);viewer.relaunch={null};viewer.adopt(1,TestPlayer.HOST,JSONObject(TestPlayer.DISPLAY))
  viewer.phase=Phase.Starting(TestPlayer.TITLE,TestPlayer.GAME,"Resuming");viewer.startRequest(TestPlayer.GAME,JSONObject(TestPlayer.DISPLAY),null)
  viewer.phase=Phase.Asking(TestPlayer.TITLE,TestPlayer.GAME,"game-on-other-screen","Hades","TV","g","tv",viewers=true)
  viewer.watch()
  assertTrue(playRows(PlayContext(viewer,s,sup,pad=pad)).none{it.key==PAD_ROW})
 }

 @Test fun no_settings_page_holds_it(){
  val s=ClientSettings(FakePrefs())
  val groups=pictureRows(s,sup,"TV")+streamingRows(s,sup,"TV")+playingRows(s)+phoneInputRows(s){}
  val rows=groups.flatMap{it.all}+mouseRows(s)
  assertTrue(rows.isNotEmpty())
  assertTrue(rows.none{it.key==PAD_ROW||it.info.title=="Virtual controller"})
 }
 @Test fun automatic_names_what_the_games_list_picks(){
  // the host says what Automatic picks for a game whose list decides.
  val call={_:String,_:String,_:String,_:JSONObject? ->reply(200,"""{"values":{"input.virtual_pad":"auto"},"automatic_pad":"xbox_360"}""")}
  val v=HostGameValues(GameStreamSettings(FakePrefs(),FakePrefs()),call,{it()},{60})
  v.readControllerType(copy)
  assertEquals("xbox_360",v.automaticType(copy))
  val s=ClientSettings(FakePrefs());val player=TestPlayer(s).playing()
  val row=playRows(PlayTab.CONTROLS,PlayContext(player,s,sup,pad=v.padChoice(copy))).single{it.key==PAD_ROW}
  assertEquals(listOf("Automatic (Xbox 360)","Xbox","Xbox 360","DualSense","DualShock 4"),(row.spec as RowSpec.Pick<*>).choices.map{it.label})
  assertEquals(listOf("Automatic (Switch Pro)") + PAD_CHOICES.drop(1).map{it.label},padChoices("switch_pro").map{it.label})
  assertFalse(padChoices("switch_pro").any{it.value=="switch_pro"})
  assertEquals(PAD_CHOICES,padChoices(null))
 }
 @Test fun stepping_quickly_shows_and_saves_only_the_last_pick(){
  val host=Host();val waiting=ArrayDeque<()->Unit>()
  val v=HostGameValues(GameStreamSettings(FakePrefs(),FakePrefs()),host::call,{waiting.addLast(it)},{60})
  v.readControllerType(copy);host.calls.clear()
  for(type in listOf("xbox","xbox_360","dualsense"))v.changeControllerType(copy,type)
  // In any order the pool runs them, the row never goes back to a step passed by.
  while(waiting.isNotEmpty()){waiting.removeLast()();assertEquals("dualsense",v.controllerType(copy))}
  assertEquals(1,host.calls.size);assertEquals("dualsense",host.pad)
  // A refused pick goes back to what the host has, not to a step it never heard of.
  host.refuse=true;v.changeControllerType(copy,"xbox");v.changeControllerType(copy,"auto")
  while(waiting.isNotEmpty())waiting.removeFirst()()
  assertEquals("dualsense",v.controllerType(copy))
 }
 @Test fun opening_the_page_does_not_undo_a_pick_that_waits_to_be_sent(){
  val host=Host();val waiting=ArrayDeque<()->Unit>()
  val v=HostGameValues(GameStreamSettings(FakePrefs(),FakePrefs()),host::call,{waiting.addLast(it)},{60})
  v.readControllerType(copy);v.changeControllerType(copy,"dualsense")
  // The page's read gets its turn first and still finds the old value.
  v.readControllerType(copy);assertEquals("dualsense",v.controllerType(copy))
  waiting.removeFirst()();assertEquals("dualsense",host.pad)
  host.pad="xbox";v.readControllerType(copy);assertEquals("another device's later pick shows","xbox",v.controllerType(copy))
 }
}
