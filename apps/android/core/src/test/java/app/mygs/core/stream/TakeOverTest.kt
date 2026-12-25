package app.mygs.core.stream

import app.mygs.core.library.Game
import app.mygs.core.library.Title
import app.mygs.receiver.HapticActuator
import app.mygs.receiver.HapticPattern
import app.mygs.receiver.HapticRouter
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import app.mygs.receiver.LatencyProfile
import app.mygs.receiver.Allowed

class TakeOverTest {
 private object Still:HapticActuator {
  override val available=false
  override val amplitudeControl=false
  override fun play(pattern:HapticPattern){}
  override fun cancel(){}
 }
 private class Player:StreamPlayer(HapticRouter(Still){0L}) {
  val sent=mutableListOf<JSONObject>()
  override fun send(action:JSONObject){sent.add(JSONObject(action.toString()))}
 }
 private val game=Game("h","1".repeat(64),"Hades","name:hades",true,true,false,"steam",false)
 private val title=Title("name:hades","Hades",listOf(game))
 private val display=JSONObject("""{"current":[1920,1080],"supported":[[1920,1080,60]]}""")
 private val options=JSONObject("""{"launch_action":"direct"}""")

 private fun starting(copy:Game=game)=Player().also{
  it.phase=Phase.Starting(title,copy,"Starting")
  it.startRequest(copy,display,options)
 }

 private fun Player.refuse(action:String,code:String){
  control("""{"ok":false,"mygs_action":"$action","error":{"code":"$code","category":"conflict","game":"Cuphead","device":"TV","game_id":"cup","device_id":"tv"}}""")
 }

 @Test fun an_old_capture_refusal_is_an_ordinary_host_error(){
  for(reply in listOf(
   """{"ok":false,"mygs_action":"launch","message":"Native cannot capture this game","error":{"code":"native-capture-unavailable","category":"unsupported"}}""",
   """{"ok":false,"mygs_action":"launch","message":"capture-action-required:{\"actions\":[\"compositor_gpu\"]}"}""",
  )){
   val player=starting()
   player.control(reply)
   val ended=player.phase as Phase.Ended
   assertEquals("This game could not start on the host.",ended.message)
   assertEquals(null,ended.question)
   assertFalse(player.prompting)
   assertEquals(listOf("launch"),player.sent.map{it.getString("type")})
  }
 }

 @Test fun the_same_game_on_another_screen_moves_here_without_asking(){
  val running=game.copy(name="Cuphead",titleKey="name:cuphead",running=true)
  val cuphead=Title("name:cuphead","Cuphead",listOf(running))
  val player=Player()
  player.phase=Phase.Starting(cuphead,running,"Resuming")
  player.startRequest(running,display,options)
  player.refuse("resume","game-on-other-screen")
  assertTrue(player.phase is Phase.Starting)
  assertFalse(player.prompting)
  assertEquals(listOf("resume","launch"),player.sent.map{it.getString("type")})
  val sent=player.sent.last()
  assertTrue(sent.getBoolean("take_over"))
  assertEquals("tv",sent.getJSONObject("take_over_from").getString("device"))
  // A game on the host's own screen moves the same way, also from a host that names nothing.
  val local=starting(game.copy(playedOnHost=true))
  local.control("""{"ok":false,"mygs_action":"launch","message":"This game is playing on the host.","error":{"code":"game-on-other-screen","category":"conflict"}}""")
  assertTrue(local.phase is Phase.Starting)
  assertTrue(local.sent.last().getBoolean("take_over"))
 }

 @Test fun a_busy_host_reads_plainly(){
  for(reply in listOf(
   """{"ok":false,"mygs_action":"launch","message":"host-busy"}""",
   """{"ok":false,"mygs_action":"launch","message":"Cuphead is playing on Box.","error":{"code":"host-busy","category":"conflict","game":"Cuphead","device":"Box","game_id":"cup","device_id":"box-id"}}""",
  )){
   val player=starting()
   player.control(reply)
   assertEquals("The host is busy. Try again soon.",(player.phase as Phase.Ended).message)
  }
 }

 @Test fun a_missing_launcher_asks_and_launches_again_with_the_answer(){
  val refusal="""{"ok":false,"mygs_action":"launch","error":{"code":"launcher-required","category":"conflict","launcher":{"id":"ubisoft","name":"Ubisoft Connect","url":"https://github.com/o/r","own_copy":false}}}"""
  val player=starting()
  player.control(refusal)
  val asked=player.phase as Phase.LauncherNeeded
  assertEquals("Needs Ubisoft Connect",asked.launcher.question)
  // The own copy is not offered here, so it is not sent.
  player.answerLauncher("own_copy")
  assertEquals(Phase.Ended(title,game,null),player.phase)
  assertEquals(1,player.sent.size)
  val again=starting()
  again.control(refusal)
  again.answerLauncher("add")
  assertTrue(again.phase is Phase.Starting)
  assertEquals("add",again.sent.last().getString("launcher"))
  assertEquals(game.id,again.sent.last().getString("game"))
 }

 @Test fun refusal_waiting_asks_close_and_start(){
  val player=starting()
  player.refuse("launch","game-waiting")
  val prompt=player.phase as Phase.Asking
  assertEquals(Phase.Asking(title,game,"game-waiting","Cuphead","TV","cup","tv"),prompt)
  assertEquals("Cuphead is still running. Close it and start Hades?",prompt.question)
  assertEquals("Close and start",prompt.confirmLabel)
  player.answer(false)
  player.answer(true)
  assertEquals(Phase.Ended(title,game,null),player.phase)
  assertEquals(1,player.sent.size)
 }

 @Test fun yes_sends_launch_with_take_over(){
  val player=starting()
  val launch=player.sent.single()
  assertFalse(launch.has("take_over"))
  player.refuse("launch","game-waiting")
  player.answer(true)
  player.answer(true)
  val confirmed=player.sent.last()
  assertEquals(2,player.sent.size)
  assertEquals(true,confirmed.getBoolean("take_over"))
  val from=confirmed.getJSONObject("take_over_from")
  assertEquals("cup",from.getString("game"))
  assertEquals("tv",from.getString("device"))
  confirmed.remove("take_over_from")
  confirmed.remove("take_over")
  val keys=launch.keys().asSequence().toSet()
  assertEquals(keys,confirmed.keys().asSequence().toSet())
  for(key in keys)assertEquals(launch.get(key).toString(),confirmed.get(key).toString())
  assertEquals(game.id,confirmed.getString("game"))
 }

 @Test fun continuing_another_devices_game_asks_with_this_devices_own_values(){
  val own=JSONObject().put("width",2412).put("height",1080).put("fps",60)
  val player=Player();player.phase=Phase.Starting(title,game,"Resuming")
  player.startRequest(game,JSONObject().put("width",1920).put("height",1080).put("fps",120),StreamSetup.launchOptions("direct"))
  player.handOver={StreamPlayer.Relaunch(own,null,LatencyProfile.BALANCED)}
  // Another game waiting is a fresh start: it keeps the game's own values.
  player.refuse("launch","game-waiting");player.answer(true)
  assertEquals(120,player.sent.last().getJSONObject("playing_display").getInt("fps"))
  player.refuse("launch","game-on-other-screen");player.answer(true)
  val sent=player.sent.last()
  assertEquals(true,sent.getBoolean("take_over"));assertEquals(own.toString(),sent.getJSONObject("playing_display").toString())
  assertFalse(sent.has("launch_action"));assertEquals(game.id,sent.getString("game"))
  assertEquals("auto",sent.getString("capture"))  // The host says the rate the game runs at: the ask is made at that rate.
  var asked:Int?=null;player.handOver={asked=it;StreamPlayer.Relaunch(own,null,LatencyProfile.BALANCED)}
  player.phase=Phase.Starting(title,game,"Resuming")
  player.control("""{"ok":false,"mygs_action":"launch","running_fps":60,"error":{"code":"game-on-other-screen","category":"conflict","game":"Cuphead","device":"TV","game_id":"cup","device_id":"tv"}}""")
  player.answer(true);assertEquals(60,asked)
 }

 @Test fun own_session_after_take_over_resumes(){
  val player=starting()
  player.refuse("launch","game-waiting")
  player.answer(true)
  player.control("""{"ok":false,"mygs_action":"launch","message":"own-session-running","running":"other"}""")
  assertEquals(listOf("launch","launch","resume"),player.sent.map{it.getString("type")})
  player.control("""{"ok":true,"mygs_action":"resume","running":"fixture"}""")
  assertEquals("stream",player.sent.last().getString("type"))
 }

 @Test fun a_named_end_shows_its_advice_and_an_unknown_one_the_message(){
  val player=Player()
  player.phase=Phase.Playing(title,game)
  player.control("""{"ok":false,"mygs_action":"connection_error","message":"timed out","end_reason":"network-lost"}""")
  assertEquals(EndReason.adviceFor("network-lost"),(player.phase as Phase.Ended).message)
  // An older host sends no code; a newer one may send a code this app does not know.
  val older=Player()
  older.phase=Phase.Playing(title,game)
  older.control("""{"ok":false,"mygs_action":"connection_error","message":"stream failed","end_reason":"later-reason"}""")
  val message=(older.phase as Phase.Ended).message!!
  assertFalse(message in EndReason.advice.values)
 }

 @Test fun an_end_without_a_host_reason_keeps_the_old_words(){
  // During the start: the step it failed at, as before.
  for(action in listOf("connection_error","session_ended")){
   val player=starting()
   player.control("""{"ok":false,"mygs_action":"$action","message":"session setup failed","end_reason":"connection-ended"}""")
   val ended=player.phase as Phase.Ended
   assertTrue(ended.message!!,ended.message!!.startsWith("The connection to ")&&" was lost. " in ended.message!!)
   assertTrue(ended.message!!,ConnectStage.entries.any{ended.message!!.endsWith(it.failure())})
   assertEquals(EndTone.ERROR,ended.tone)
  }
  // While playing: the connection-lost line, in the error tone.
  for(action in listOf("connection_error","session_ended")){
   val playing=Player();playing.phase=Phase.Playing(title,game)
   playing.control("""{"ok":false,"mygs_action":"$action","message":"x","end_reason":"connection-ended"}""")
   val ended=playing.phase as Phase.Ended
   assertTrue(ended.message!!,ended.message!!.startsWith("The connection to ")&&ended.message!!.endsWith(" was lost"))
   assertEquals(EndTone.ERROR,ended.tone)
  }
 }

 @Test fun how_a_game_ended_picks_its_line_and_tone(){
  fun ended(json:String):Phase.Ended{val p=Player();p.phase=Phase.Playing(title,game);p.control(json);return p.phase as Phase.Ended}
  // A game that quit is a normal end: neutral, never red.
  val quit=ended("""{"ok":false,"mygs_action":"session_ended","message":"Game ended. Reconnect to browse or start another game.","end_reason":"game-quit"}""")
  assertEquals("Game ended" to EndTone.NEUTRAL,quit.message to quit.tone)
  val crashed=ended("""{"ok":false,"mygs_action":"session_ended","message":"Game ended. Reconnect to browse or start another game.","end_reason":"game-crashed"}""")
  assertEquals("The game crashed" to EndTone.ERROR,crashed.message to crashed.tone)
  val killed=ended("""{"ok":false,"mygs_action":"session_ended","message":"Game ended. Reconnect to browse or start another game.","end_reason":"game-killed"}""")
  assertEquals(EndTone.WARN,killed.tone)
  // A host error without a code keeps the error look, and never the host's wording.
  val failed=ended("""{"ok":false,"mygs_action":"session_ended","message":"closed by peer: connection ended (code 0). Reconnect to browse or start another game."}""")
  assertEquals(EndTone.ERROR,failed.tone)
  assertTrue(failed.message!!.startsWith("The connection to ")&&failed.message!!.endsWith(" was lost"))
  // A hand-over seen by status is a normal end that says nothing.
  val continued=ended("""{"ok":false,"mygs_action":"session_ended","message":"Continued on another device. Reconnect to browse or start another game.","code":"continued"}""")
  assertEquals(null to EndTone.NEUTRAL,continued.message to continued.tone)
 }

 @Test fun another_device_taking_the_game_ends_quietly(){
  val player=Player()
  player.phase=Phase.Playing(title,game)
  player.control("""{"ok":false,"mygs_action":"connection_error","message":"the connection closed","code":"continued","device":"Phone"}""")
  assertEquals(Phase.Ended(title,game,null,tone=EndTone.NEUTRAL),player.phase)
 }
 @Test fun losing_window_focus_lets_go_of_what_is_held(){
  val p=starting();p.input.allowed=Allowed(keyboard=true)
  p.input.virtualKey(30,true)
  p.windowFocus(false)
  assertEquals(0,p.input.snapshot().getJSONArray("keyboard_keys").length())
 }
}
