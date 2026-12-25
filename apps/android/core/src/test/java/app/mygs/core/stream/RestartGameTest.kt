package app.mygs.core.stream

import app.mygs.core.settings.ClientSettings
import app.mygs.core.settings.FakePrefs
import app.mygs.receiver.LatencyProfile
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import app.mygs.receiver.Allowed
import app.mygs.core.settings.GameStreamSettings
import app.mygs.core.settings.HostGameValues
import app.mygs.receiver.ControllerLane
import app.mygs.receiver.stableIdentity
import app.mygs.receiver.ControllerType
import app.mygs.receiver.Capabilities

/** Restart game and what closing the overlay does, on a [StreamPlayer] without a host ([TestPlayer]). */
class RestartGameTest {
 private val closed="""{"ok":true,"mygs_action":"close"}"""
 private val ended="""{"ok":false,"mygs_action":"session_ended","message":"The game closed"}"""
 private fun player(s:ClientSettings=ClientSettings(FakePrefs()))=TestPlayer(s).playing().also{p->
  p.relaunch={StreamPlayer.Relaunch(JSONObject(TestPlayer.DISPLAY).put("hdr",s.hdr),StreamSetup.launchOptions(),LatencyProfile.parse(s.latency))}
 }

 @Test fun restart_closes_the_game_then_starts_it_again_with_the_saved_values(){
  val s=ClientSettings(FakePrefs());val p=player(s)
  s.changeHdr(false);s.changeLatency("quality")
  assertTrue(p.canRestart)
  p.openMenu();p.restartGame()
  // The overlay goes, the start screen shows and only the close went out: no reattach on the way.
  assertFalse(p.menu)
  assertEquals(Phase.Starting(TestPlayer.TITLE,TestPlayer.GAME.copy(running=false),"Restarting"),p.phase)
  assertEquals(listOf("close"),p.types)
  // A second press, a Close game and a late Later change nothing while it waits.
  p.restartGame();p.closeGame()
  assertEquals(listOf("close"),p.types);assertTrue(p.begun.isEmpty())
  p.control(closed)
  val start=p.begun.single()
  assertEquals(TestPlayer.HOST,start.host);assertEquals(TestPlayer.TITLE,start.title)
  // A launch, not a resume: the game is down.
  assertFalse(start.game.running);assertEquals(TestPlayer.GAME.id,start.game.id)
  assertFalse(start.plan.playingDisplay.getBoolean("hdr"));assertEquals(LatencyProfile.QUALITY,start.plan.latency)
  assertEquals(listOf("close","launch"),p.types)
  assertEquals(Phase.Starting(TestPlayer.TITLE,start.game,"Starting"),p.phase)
  // The normal start from here: the stages, then the picture.
  p.control("""{"ok":true,"mygs_action":"launch_progress","phase":"preparing"}""")
  assertEquals("Preparing",(p.phase as Phase.Starting).stage)
  p.control("""{"ok":true,"mygs_action":"launch","running":"fixture"}""")
  assertEquals("stream",p.types.last())
  p.attached()
  assertEquals(Phase.Playing(TestPlayer.TITLE,start.game),p.phase)
  // The new game runs with the saved values: nothing is pending any more.
  assertTrue(p.restart!!.rows(restartValues(s),restartValues(s).keys).isEmpty())
 }

 @Test fun nothing_the_old_session_still_sends_can_end_the_new_start(){
  val p=player();val old=p.gen
  p.restartGame()
  // While the close is awaited the old stream's other words are not acted on.
  p.sessionControl(old,"""{"ok":true,"mygs_action":"stream","media_state":"streaming"}""")
  assertEquals("Restarting",(p.phase as Phase.Starting).stage)
  p.sessionControl(old,closed)
  assertEquals(1,p.begun.size);assertTrue(p.gen>old)
  // Late words of the old session: its end, its error, a second close reply, and its close timer.
  p.sessionControl(old,ended)
  p.sessionControl(old,closed)
  p.sessionControl(old,"""{"ok":false,"mygs_action":"connection_error","message":"the connection closed"}""")
  p.sessionError(old,"Receiver failed",null)
  p.closeTimedOut()
  assertEquals(1,p.begun.size)
  assertEquals("Starting",(p.phase as Phase.Starting).stage)
  // The new session's own failure is the normal failure screen.
  p.sessionControl(p.gen,"""{"ok":false,"mygs_action":"launch","message":"The game could not start"}""")
  assertTrue((p.phase as Phase.Ended).message!!.isNotEmpty())
 }

 @Test fun only_the_hosts_ok_to_the_close_relaunches(){
  // A drop before the reply proves nothing closed: a launch then would resume the old game.
  for(event in listOf<(TestPlayer)->Unit>({it.control(ended)},{it.sessionError(it.gen,"Receiver failed",null)},
   {it.control("""{"ok":false,"mygs_action":"connection_error","message":"the connection closed"}""")})){
   val p=player();p.restartGame();event(p)
   assertEquals("The game could not be closed",(p.phase as Phase.Ended).message)
   assertTrue(p.begun.isEmpty());assertEquals(listOf("close"),p.types)
  }
  // Another device took the game over while the close waited.
  val taken=player();taken.restartGame()
  taken.control("""{"ok":false,"mygs_action":"connection_error","code":"continued","device":"Laptop"}""")
  val end=taken.phase as Phase.Ended
  assertEquals(null,end.message);assertTrue(taken.begun.isEmpty())
 }

 @Test fun a_close_the_host_refuses_or_never_answers_does_not_launch(){
  val refused=player();refused.restartGame()
  refused.control("""{"ok":false,"mygs_action":"close"}""")
  assertEquals("The game could not be closed",(refused.phase as Phase.Ended).message);assertTrue(refused.begun.isEmpty())
  val silent=player();silent.restartGame();silent.closeTimedOut()
  assertEquals("The game could not be closed",(silent.phase as Phase.Ended).message);assertTrue(silent.begun.isEmpty())
  // Close game still ends quietly when the host does not answer.
  val closing=player();closing.closeGame();closing.closeTimedOut()
  assertNull((closing.phase as Phase.Ended).message)
  assertEquals(EndTone.NEUTRAL,(closing.phase as Phase.Ended).tone)
 }

 @Test fun close_game_ends_the_stream_at_once_and_the_host_closes_behind_it(){
  val p=player();val asked=mutableListOf<String>()
  p.closeOnHost={id,_->asked+=id}
  p.openMenu();p.closeGame()
  // No wait for the host: the stream is over, the game shows as closed and the close is handed over.
  val ended=p.phase as Phase.Ended
  assertFalse(ended.game.running);assertNull(ended.message);assertFalse(p.menu)
  // A close the owner asked for is not an error.
  assertEquals(EndTone.NEUTRAL,ended.tone)
  assertEquals(listOf(TestPlayer.HOST.id),asked);assertTrue(p.types.isEmpty())
  // The host could not: the game page says so.
  p.closeFailed("Den did not answer")
  assertEquals("Den did not answer",(p.phase as Phase.Ended).message)
  assertEquals(EndTone.ERROR,(p.phase as Phase.Ended).tone)
  // Leaving is not closing: the game keeps running and nothing is asked of the host.
  val left=player();left.closeOnHost={id,_->asked+=id}
  left.leave()
  assertTrue((left.phase as Phase.Ended).game.running);assertEquals(1,asked.size)
 }

 @Test fun a_restart_the_app_cannot_launch_ends_in_the_failure_screen(){
  val p=player();p.relaunch={null}
  p.restartGame();p.control(closed)
  assertEquals("The game could not start",(p.phase as Phase.Ended).message)
 }

 @Test fun only_a_device_that_may_close_the_game_is_offered_the_restart(){
  // No launch path from the app: no restart.
  val bare=TestPlayer(ClientSettings(FakePrefs())).playing()
  assertFalse(bare.canRestart);bare.restartGame();assertTrue(bare.sent.isEmpty());assertTrue(bare.phase is Phase.Playing)
  // A viewer watches another device's game.
  val viewer=TestPlayer(ClientSettings(FakePrefs()))
  viewer.relaunch={null};viewer.adopt(1,TestPlayer.HOST,JSONObject(TestPlayer.DISPLAY))
  viewer.phase=Phase.Starting(TestPlayer.TITLE,TestPlayer.GAME,"Resuming");viewer.startRequest(TestPlayer.GAME,JSONObject(TestPlayer.DISPLAY),null)
  viewer.phase=Phase.Asking(TestPlayer.TITLE,TestPlayer.GAME,"game-on-other-screen","Hades","TV","g","tv",viewers=true)
  viewer.watch()
  viewer.control("""{"ok":true,"mygs_action":"watch","media_state":"streaming","video":{"codec":"hevc","width":1920,"height":1080,"fps":60}}""")
  assertTrue(viewer.phase is Phase.Playing&&viewer.watching)
  assertFalse(viewer.canRestart);assertFalse(viewer.canClose)
  val before=viewer.sent.size;viewer.restartGame()
  assertEquals(before,viewer.sent.size);assertTrue(viewer.phase is Phase.Playing)
  // Not while it starts.
  val starting=player();starting.phase=Phase.Starting(TestPlayer.TITLE,TestPlayer.GAME,"Starting")
  assertFalse(starting.canRestart)
 }

 @Test fun closing_the_overlay_waits_for_the_restart_prompt_and_later_closes_it(){
  val p=player();var due=true;var asked=0
  p.restartAsk={asked++;due}
  p.openMenu();p.closeMenu()
  assertTrue(p.menu);assertEquals(1,asked)
  // Later: the screen notes it, then the overlay closes.
  due=false;p.closeMenu()
  assertFalse(p.menu)
  // Close game never waits for it.
  due=true;p.openMenu();p.closeGame()
  assertFalse(p.menu);assertEquals(listOf("close"),p.types)
 }

 @Test fun keyboard_and_paste_close_the_overlay_through_the_restart_prompt(){
  val p=player();p.attached();p.input.allowed=Allowed(keyboard=true)
  p.control("""{"mygs_action":"text_input","supported":true}""")
  var due=true;p.restartAsk={due}
  p.openMenu();p.openKeyboard()
  // The prompt shows first; Later closes the overlay and the keyboard opens.
  assertTrue(p.menu);assertEquals(0,p.keyboardAsked)
  due=false;p.closeMenu()
  assertFalse(p.menu);assertEquals(1,p.keyboardAsked)
  // Paste as typing the same way; Restart drops it.
  due=true;p.openMenu();p.pasteAsTyping("hi");assertTrue(p.menu)
  p.restartGame()
  assertFalse(p.menu);assertEquals(1,p.keyboardAsked);assertEquals("close",p.types.last())
 }

 @Test fun closing_the_overlay_reattaches_for_a_delivery_change_and_rebuilds_this_devices_playback(){
  val s=ClientSettings(FakePrefs());val p=TestPlayer(s).playing()
  // Nothing changed: no reconnect.
  p.openMenu();p.closeMenu()
  assertTrue(p.sent.isEmpty());assertFalse(p.reconnecting)
  // A delivery choice is decided at each attach: Forward error correction, here.
  p.openMenu();s.changeFec("off")
  assertTrue(p.sent.isEmpty())
  p.closeMenu()
  assertEquals(listOf("stream"),p.types);assertTrue(p.reconnecting);assertTrue(p.rebuilt.isEmpty())
  assertFalse(p.sent.last().getJSONObject("playing_display").getBoolean("fec"))
  p.attached();assertFalse(p.reconnecting)
  // The same choices again: no second reconnect.
  p.openMenu();p.closeMenu();assertEquals(1,p.sent.size)
  // Latency and the audio effects are this device's playback: built again with the reattach. Latency carries the late packet window with it.
  for((i,change) in listOf<()->Unit>({s.changeLatency("quality")},{s.changeSystemAudioEffects(true)}).withIndex()){
   p.openMenu();change();p.closeMenu()
   assertEquals(i+1,p.rebuilt.size);assertEquals(StreamSetup.Playback.of(s),p.rebuilt.last())
   assertEquals(i+2,p.sent.size);assertEquals("stream",p.types.last());assertTrue(p.reconnecting)
   p.attached()
  }
  assertEquals(StreamSetup.Playback("quality",true),p.rebuilt.last())
  assertEquals(120,p.sent.last().getJSONObject("playing_display").getInt("late_window_ms"))
  // A change made while the overlay is closed (the game's More sheet on the phone) reaches the stream at its next word.
  s.changeStreamAudio(false);p.attached()
  assertEquals("stream",p.types.last());assertFalse(p.sent.last().getJSONObject("playing_display").getBoolean("audio"))
 }

 @Test fun saved_game_settings_leave_two_pads_in_distinct_tv_and_phone_slots(){
  for(phone in listOf(false,true)){
   val prefs=FakePrefs()
   prefs.edit().putBoolean("separate_players",false).apply()
   val gameSettings=GameStreamSettings(FakePrefs(),prefs,tv=!phone)
   gameSettings.replace(TestPlayer.TITLE,HostGameValues.fromHost(
    JSONObject("""{"input.separate_players":false,"input.deadzone":10}""")))
   val saved=gameSettings.forGame(TestPlayer.TITLE)
   assertEquals(10,gameSettings.values(TestPlayer.TITLE)["deadzone"])
   val p=TestPlayer(saved)
   if(phone)p.lane=ControllerLane(stableIdentity("phone","touch"))
   p.playing();p.attached()
   val slots=checkNotNull(p.input.slots)
   val pads=listOf("DualSense" to ControllerType.DUALSENSE,"Xbox" to ControllerType.XBOX)
   pads.forEachIndexed{i,(name,type)->
    val controller=slots.assign(10+i,name)!!
    controller.arrive(type,Capabilities(false,false,true))
    slots.accepted(controller.slot,controller.generation,JSONObject("""{"ok":true,"emulators":[[${controller.slot},"xbox"]]}"""))
   }
   val state=p.input.snapshot(p.lane).getJSONArray("controllers")
   assertEquals(listOf(0,1),List(state.length()){state.getJSONObject(it).getInt("slot")})
  }
 }

 @Test fun a_live_size_the_running_game_took_owes_no_restart(){
  val s=ClientSettings(FakePrefs());val p=TestPlayer(s).playing();p.attached()
  p.live!!.save=s::saveLive
  assertTrue(p.live!!.begin(JSONObject().put("display.resolution","1280x720")))
  p.control("""{"mygs_action":"session.settings.apply","ok":true,"settings":{"applied":{"display.resolution":"1280x720"}}}""")
  assertEquals("1280x720",s.exactResolution)
  assertTrue(p.restart!!.rows(restartValues(s),listOf("picture:resolution")).isEmpty())
 }
 @Test fun a_game_left_running_keeps_what_it_owes_after_another_game_played_here(){
  val s=ClientSettings(FakePrefs());val p=TestPlayer(s)
  val a=TestPlayer.GAME;val b=a.copy(id="2".repeat(64))
  val display=JSONObject(TestPlayer.DISPLAY)
  p.adopt(1,TestPlayer.HOST,display,a.copy(running=false))
  s.changeHdr(false)
  assertEquals(listOf("picture:hdr"),p.restart!!.rows(restartValues(s),listOf("picture:hdr")))
  // Another game plays, then the first one is resumed: it still runs with HDR on.
  p.adopt(2,TestPlayer.HOST,display,b.copy(running=false))
  assertTrue(p.restart!!.rows(restartValues(s),listOf("picture:hdr")).isEmpty())
  p.adopt(3,TestPlayer.HOST,display,a)
  assertEquals(listOf("picture:hdr"),p.restart!!.rows(restartValues(s),listOf("picture:hdr")))
  // A new start of it takes the saved values.
  p.adopt(4,TestPlayer.HOST,display,a.copy(running=false))
  assertTrue(p.restart!!.rows(restartValues(s),listOf("picture:hdr")).isEmpty())
 }
}
