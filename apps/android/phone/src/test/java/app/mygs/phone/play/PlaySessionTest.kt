package app.mygs.phone.play

import app.mygs.core.virtual.ControllerChoice
import app.mygs.core.virtual.OnScreen
import app.mygs.core.virtual.defaults
import app.mygs.core.virtual.GyroMode
import app.mygs.core.virtual.GyroSetting
import app.mygs.core.virtual.Kind
import app.mygs.receiver.Capabilities
import app.mygs.receiver.ControllerLane
import app.mygs.receiver.ControllerType
import app.mygs.receiver.InputCapture
import app.mygs.receiver.PadSlots
import app.mygs.receiver.PadBit
import app.mygs.receiver.stableIdentity
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import app.mygs.core.virtual.VirtualController
import app.mygs.receiver.Allowed
import app.mygs.receiver.VirtualPad
import app.mygs.receiver.Source

class PlaySessionTest {
 private class FakePort:PlaySession.Port {
  val log=ArrayList<String>()
  var enabled=true
  override val sessionId:String?="s1"
  override fun send(json:String):Boolean{val t=JSONObject(json).getString("type");if(t=="input"&&!enabled)return false;log+="command $json";return true}
  override fun input(enabled:Boolean){this.enabled=enabled;log+="input $enabled"}
  override fun mute(muted:Boolean){log+="mute $muted"}
  fun commands(type:String)=log.filter{it.startsWith("command ")}.map{JSONObject(it.removePrefix("command "))}.filter{it.getString("type")==type}
 }
 private val xbox=defaults().first{it.kind==Kind.XBOX}
 private val keyboard=defaults().first{it.kind==Kind.KEYBOARD_MOUSE}
 private val stream=JSONObject("""{"ok":true,"mygs_action":"stream","session_id":"s1","media_state":"streaming","input_capabilities":{"keyboard":true}}""")
 private fun seated(slotKind:String="xbox",slot:Int=0)=JSONObject().put("ok",true).put("mygs_action","controllers").put("emulators",JSONArray().put(JSONArray().put(slot).put(slotKind)))

 /** A session playing with its arrival seated and every gate condition met. */
 private fun playing(port:FakePort,vc:VirtualController=xbox):PlaySession {
  val s=PlaySession(port,InputCapture(),ControllerLane(stableIdentity("install","phone")))
  s.begin(ControllerChoice(OnScreen.AUTO,vc))
  s.surface=true;s.focused=true;s.foreground()
  s.capture.allowed=Allowed(keyboard=true)
  s.replied(stream)
  s.replied(seated())
  assertTrue(s.allowed)
  port.log.clear()
  return s
 }

 // The panel's Guide button row: only while a controller plays, from the physical one when it plays, else on the on-screen state.
 @Test fun the_guide_button_comes_from_the_playing_controller() {
  val s=playing(FakePort())
  assertTrue(s.hasGuide);assertNull(s.padId)
  s.pad.buttons=1 shl PadBit.SOUTH
  s.virtualGuide(true);assertEquals((1 shl PadBit.GUIDE) or (1 shl PadBit.SOUTH),s.pad.buttons)
  s.virtualGuide(false);assertEquals(1 shl PadBit.SOUTH,s.pad.buttons)
  // The on-screen controller rewrites the pad whole on each input tick (gyro, auto-fire) and touch: the held Guide stays in what is sent.
  val out=CaptureOut(s.capture,s.pad,{s.extra}){}
  fun sent()=s.capture.snapshot(s.lane).toString()
  s.pad.buttons=0;s.virtualGuide(true)
  val held=sent()
  synchronized(s.capture){out.pad(VirtualPad())}
  assertEquals(1 shl PadBit.GUIDE,s.pad.buttons);assertEquals(held,sent())
  s.virtualGuide(false);synchronized(s.capture){out.pad(VirtualPad())}
  assertEquals(0,s.pad.buttons);assertNotEquals(held,sent())
  // A closed gate drops it with everything else held.
  s.virtualGuide(true);s.panelOpen=true;assertEquals(0,s.extra);s.panelOpen=false
  s.choice!!.physicalConnected(7,ControllerType.XBOX,Capabilities(motion=false,touchpad=false,rumble=true));s.swaps()
  assertTrue(s.hasGuide);assertEquals(7,s.padId)
  val keys=playing(FakePort(),keyboard)
  assertFalse(keys.hasGuide);assertNull(keys.padId)
  val rows=java.io.File("src/main/java/app/mygs/phone/play/ControlsTab.kt").readText()
  assertTrue(rows.contains("""if(session.hasGuide)RowSpec.Link(GUIDE_ROW,SettingInfo("Guide button",""),"",open=player::guideButton)"""))
  // The row goes through the restart prompt as Keyboard does.
  assertTrue(java.io.File("src/main/java/app/mygs/phone/play/PhonePlayer.kt").readText().contains("closeThen(::guideRowTap)"))
 }

 @Test fun a_promoted_viewer_can_use_its_controls_without_another_stream_attach() {
  val port=FakePort()
  val s=PlaySession(port,InputCapture(),ControllerLane(stableIdentity("install","phone")))
  s.begin(ControllerChoice(OnScreen.AUTO,xbox))
  s.surface=true;s.focused=true;s.foreground()
  s.replied(JSONObject("""{"mygs_action":"watch","ok":true,"session_id":"s1","media_state":"streaming"}"""))
  assertFalse(s.allowed)
  assertTrue(port.commands("controllers").isEmpty())
  s.replied(JSONObject("""{"mygs_action":"screen_role","ok":true,"role":"lead"}"""))
  assertTrue(s.allowed)
  assertEquals(1,port.commands("controllers").size)
 }

 @Test fun background_sends_neutral_first() {
  val port=FakePort();val s=playing(port)
  s.pad.buttons=1 shl PadBit.SOUTH;s.capture.virtualKey(30,true)
  assertTrue(s.shown)
  s.background()
  assertFalse(s.allowed)
  // The play screen's once-a-second sampling stops on this.
  assertFalse(s.shown)
  val first=port.log.first();val gate=port.log.indexOf("input false")
  assertTrue(first,first.startsWith("command "))
  assertTrue(gate>0)
  val state=JSONObject(first.removePrefix("command ")).getJSONObject("state")
  assertEquals("input",JSONObject(first.removePrefix("command ")).getString("type"))
  assertEquals(0,state.getJSONArray("controllers").getJSONObject(0).getJSONObject("state").getInt("buttons"))
  assertEquals(0,state.getJSONArray("keyboard_keys").length())
  assertEquals(0,state.getJSONObject("controller").getInt("buttons"))
  assertTrue(port.log.contains("mute true"))
 }

 @Test fun no_replay_after_return() {
  val port=FakePort();val s=playing(port)
  s.background();port.log.clear()
  // Pressed while away: never sent on return.
  s.capture.virtualKey(30,true)
  s.foreground()
  assertTrue(s.allowed)
  assertEquals(listOf("input true","mute false"),port.log)
  assertEquals(0,s.capture.snapshot(s.lane).getJSONArray("keyboard_keys").length())
 }

 @Test fun gate_closed_while_panel_open() {
  val port=FakePort();val s=playing(port)
  s.panelOpen=true
  assertFalse(s.allowed);assertTrue(port.log.contains("input false"))
  s.panelOpen=false
  assertTrue(s.allowed);assertEquals("input true",port.log.last())
 }

 @Test fun audio_focus_loss_mutes_and_closes_the_gate() {
  val port=FakePort();val s=playing(port)
  s.audio=false
  assertFalse(s.allowed);assertTrue(port.log.containsAll(listOf("input false","mute true")))
  s.audio=true
  assertTrue(s.allowed);assertEquals("mute false",port.log.last())
 }

 @Test fun the_gate_waits_for_the_stream() {
  val port=FakePort()
  val s=PlaySession(port,InputCapture(),ControllerLane(stableIdentity("install","phone")))
  s.begin(ControllerChoice(OnScreen.AUTO,xbox));s.surface=true;s.focused=true;s.foreground()
  assertFalse(s.allowed)
  s.replied(JSONObject("""{"ok":true,"mygs_action":"stream","session_id":"s1","media_state":"starting"}"""))
  assertFalse(s.allowed)
  s.replied(JSONObject("""{"ok":true,"mygs_action":"media_state","media_state":"streaming"}"""))
  assertTrue(s.allowed)
  s.stopped()
  assertFalse(s.allowed)
 }

 @Test fun the_attach_seats_the_virtual_controller_and_holds_its_snapshots() {
  val port=FakePort()
  val s=PlaySession(port,InputCapture(),ControllerLane(stableIdentity("install","phone")))
  s.begin(ControllerChoice(OnScreen.AUTO,xbox))
  s.replied(stream)
  val arrival=port.commands("controllers").single().getJSONArray("arrivals").getJSONObject(0)
  assertEquals("xbox",arrival.getString("type"));assertEquals(1L,arrival.getLong("generation"))
  s.pad.buttons=1 shl PadBit.SOUTH
  assertEquals(0,s.capture.snapshot(s.lane).getJSONArray("controllers").length())
  s.replied(seated())
  assertEquals(1 shl PadBit.SOUTH,s.capture.snapshot(s.lane).getJSONArray("controllers").getJSONObject(0).getJSONObject("state").getInt("buttons"))
 }

 @Test fun connecting_a_pad_hides_and_releases_touch_without_using_its_slot(){
  val port=FakePort();val s=playing(port)
  s.choice!!.physicalConnected(7,ControllerType.DUALSENSE,Capabilities(true,true,true));s.swaps()
  assertFalse(s.showing)
  val neutral=port.commands("input").single().getJSONObject("state").getJSONArray("controllers").getJSONObject(0)
  assertEquals(0,neutral.getInt("slot"));assertEquals(0,neutral.getJSONObject("state").getInt("buttons"))
  assertTrue(port.commands("controllers").isEmpty());assertFalse(s.lane.live)
  s.choice!!.physicalGone(7);s.swaps()
  assertTrue(s.showing)
  val arrival=port.commands("controllers").single().getJSONArray("arrivals").getJSONObject(0)
  assertEquals("xbox",arrival.getString("type"));assertEquals(0,arrival.getInt("slot"))
 }
 private val physicalCaps=Capabilities(false,false,true)
 private fun FakePort.lastArrival()=commands("controllers").last().getJSONArray("arrivals").getJSONObject(0)
 private fun phoneWithSlots(port:FakePort,setting:OnScreen,connected:Boolean=false):PlaySession {
  val capture=InputCapture().apply{slots=PadSlots(1,phone=true){stableIdentity(it,"pad")}}
  val s=PlaySession(port,capture,ControllerLane(stableIdentity("install","phone")))
  val choice=ControllerChoice(setting,xbox)
  if(connected)choice.physicalConnected(7,ControllerType.XBOX,physicalCaps)
  s.begin(choice);s.swaps();s.surface=true;s.focused=true;s.foreground()
  return s
 }

 @Test fun auto_with_a_pad_before_attach_seats_only_the_pad_in_slot_zero(){
  val port=FakePort();val s=phoneWithSlots(port,OnScreen.AUTO,connected=true)
  s.replied(stream)
  assertTrue(port.commands("controllers").isEmpty())
  assertEquals(0,s.capture.slots!!.assign(7,"pad")!!.slot)
 }

 @Test fun auto_hands_slot_zero_to_a_new_pad_and_back_to_touch(){
  val port=FakePort();val s=phoneWithSlots(port,OnScreen.AUTO)
  s.replied(stream);s.replied(seated())
  val touchGeneration=port.lastArrival().getLong("generation")
  s.choice!!.physicalConnected(7,ControllerType.XBOX,physicalCaps);s.swaps()
  assertFalse(s.lane.live)
  val slots=s.capture.slots!!
  val pad=slots.assign(7,"pad")!!
  port.send(pad.arrive(ControllerType.XBOX,physicalCaps).toString())
  assertEquals(0,port.lastArrival().getInt("slot"))
  assertEquals(listOf("controllers","input","controllers"),port.log.filter{it.startsWith("command ")}
   .map{JSONObject(it.removePrefix("command ")).getString("type")})
  assertTrue(pad.generation>touchGeneration)
  slots.accepted(0,pad.generation,seated())
  assertEquals(1,s.capture.snapshot(s.lane).getJSONArray("controllers").length())
  slots.gone(7);s.choice!!.physicalGone(7);s.swaps()
  assertEquals(0,port.lastArrival().getInt("slot"))
  assertTrue(port.lastArrival().getLong("generation")>pad.generation)
 }

 @Test fun an_assignment_before_the_device_callback_still_releases_touch(){
  val port=FakePort();val s=phoneWithSlots(port,OnScreen.AUTO)
  s.replied(stream);s.replied(seated())
  assertEquals(0,s.capture.slots!!.assign(7,"pad")!!.slot)
  s.padsChanging()
  assertFalse(s.lane.live)
 }

 @Test fun on_seats_touch_in_slot_zero_and_the_pad_in_slot_one(){
  val port=FakePort();val s=phoneWithSlots(port,OnScreen.ON,connected=true)
  s.replied(stream)
  assertEquals(0,port.lastArrival().getInt("slot"))
  assertEquals(1,s.capture.slots!!.assign(7,"pad")!!.slot)
 }

 @Test fun with_controller_seats_the_pad_first_and_touch_after_it(){
  val port=FakePort();val s=phoneWithSlots(port,OnScreen.BOTH,connected=true)
  val pad=s.capture.slots!!.assign(7,"pad")!!
  s.replied(stream)
  assertEquals(0,pad.slot);assertEquals(1,port.lastArrival().getInt("slot"))
 }

 @Test fun with_controller_moves_touch_clear_before_the_next_pad_arrives(){
  val port=FakePort();val s=phoneWithSlots(port,OnScreen.BOTH)
  s.replied(stream)
  val slots=s.capture.slots!!
  val first=slots.assign(7,"pad")!!
  s.choice!!.physicalConnected(7,ControllerType.XBOX,physicalCaps)
  s.swaps()
  // A late reply for the old touch arrival cannot seat the new lane.
  s.replied(seated())
  assertFalse(s.lane.live)
  assertEquals(0,first.slot);assertEquals(1,port.lastArrival().getInt("slot"))
  s.replied(seated(slot=1));assertTrue(s.lane.live)
  val second=slots.assign(8,"other pad")!!
  s.padsChanging()
  assertFalse(s.lane.live)
  port.send(second.arrive(ControllerType.XBOX,physicalCaps).toString())
  s.syncTouch()
  val slotsSent=port.commands("controllers").map{it.getJSONArray("arrivals").getJSONObject(0).getInt("slot")}
  assertEquals(listOf(0,1,1,2),slotsSent)
  slots.accepted(1,second.generation,seated(slot=1));s.replied(seated(slot=2))
  val state=s.capture.snapshot(s.lane).getJSONArray("controllers")
  assertEquals(setOf(1,2),List(state.length()){state.getJSONObject(it).getInt("slot")}.toSet())
  assertEquals(2,state.length())
 }

 @Test fun keyboard_and_mouse_sends_no_arrival() {
  val port=FakePort()
  val s=PlaySession(port,InputCapture(),ControllerLane(stableIdentity("install","phone")))
  s.begin(ControllerChoice(OnScreen.ON,keyboard))
  s.replied(stream)
  assertTrue(port.commands("controllers").isEmpty())
  assertEquals(0,s.capture.snapshot(s.lane).getJSONArray("controllers").length())
 }

 @Test fun a_refused_or_garbled_reply_leaves_the_slot_unseated() {
  val port=FakePort()
  val s=PlaySession(port,InputCapture(),ControllerLane(stableIdentity("install","phone")))
  s.begin(ControllerChoice(OnScreen.AUTO,xbox));s.replied(stream)
  s.replied(JSONObject("""{"ok":true,"mygs_action":"controllers","emulators":[["x"]]}"""))
  assertNull(s.lane.emulator)
  assertEquals(0,s.capture.snapshot(s.lane).getJSONArray("controllers").length())
 }
 @Test fun a_permanent_audio_loss_while_away_ends_when_focus_is_regained_on_return() {
  val port=FakePort();val s=playing(port)
  s.background();s.audio=false
  // The activity asks for focus again on return and gets it.
  s.foreground();s.audio=true
  assertTrue(s.allowed);assertEquals("input true",port.log[port.log.size-2]);assertEquals("mute false",port.log.last())
 }

 @Test fun focus_regained_while_shown_reopens_and_the_activity_asks_again_after_a_permanent_loss_or_a_call() {
  val port=FakePort();val s=playing(port)
  s.audio=false
  // The shade closes over the play screen and the activity gets the sound back: input and sound return without leaving MyGS.
  s.audio=true
  assertTrue(s.allowed);assertEquals("mute false",port.log.last())
  val activity=java.io.File("src/main/java/app/mygs/phone/PhoneActivity.kt").readText()
  // During a call the request is delayed, and its gain arrives when the call ends.
  assertTrue(activity.contains(".setAcceptsDelayedFocusGain(true)"))
  assertTrue(activity.contains("AudioManager.AUDIOFOCUS_LOSS->{session.audio=false;focusGone=true}"))
  assertTrue(activity.contains("if(hasFocus&&app.player.active&&focusGone)audioFocus()"))
 }
 @Test fun a_new_receiver_session_gets_the_gate_and_the_mute_as_they_are() {
  val port=FakePort();val s=playing(port)
  s.audio=false;s.stopped()
  // The next stream's receiver session starts with input on and the sound up; it is told at once.
  s.begin(ControllerChoice(OnScreen.AUTO,xbox));port.log.clear()
  s.resend()
  assertEquals(listOf("input false","mute true"),port.log)
  s.audio=true;s.replied(stream)
  assertTrue(s.allowed);assertTrue(port.log.containsAll(listOf("input true","mute false")))
  assertTrue(java.io.File("src/main/java/app/mygs/phone/play/PhonePlayer.kt").readText().contains("override fun sessionCreated()=session.resend()"))
  assertTrue(java.io.File("../core/src/main/java/app/mygs/core/stream/StreamPlayer.kt").readText().contains("created.slots=slots\n  sessionCreated()"))
 }
 @Test fun an_unanswered_or_unsent_arrival_is_retried_and_said_after_3_s() {
  val port=FakePort();var now=0L;var queue=false
  val p=object:PlaySession.Port by port{override fun send(json:String)=queue&&port.send(json)}
  val s=PlaySession(p,InputCapture(),ControllerLane(stableIdentity("install","phone"))){now}
  s.begin(ControllerChoice(OnScreen.AUTO,xbox))
  s.replied(stream)
  assertTrue(port.commands("controllers").isEmpty())
  // The queue takes it on the next tick.
  queue=true;now=20;s.tick()
  assertEquals(1,port.commands("controllers").size)
  now=500;s.tick();assertEquals(1,port.commands("controllers").size)
  now=1020;s.tick();assertEquals(2,port.commands("controllers").size)
  assertFalse(s.notSeated)
  now=3000;s.tick();assertTrue(s.notSeated);assertEquals(3,port.commands("controllers").size)
  s.replied(seated())
  assertFalse(s.notSeated);assertEquals("xbox",s.lane.emulator)
  // Seated: no more retries.
  now=9000;s.tick();assertEquals(3,port.commands("controllers").size)
 }
 @Test fun the_last_virtual_controller_stays_while_a_pad_plays_so_its_layout_can_fade() {
  val s=playing(FakePort())
  assertTrue(s.showing);assertSame(xbox,s.virtual)
  s.choice!!.physicalConnected(7,ControllerType.DUALSENSE,Capabilities(motion=false,touchpad=false,rumble=true));s.swaps()
  assertFalse(s.showing);assertSame(xbox,s.virtual)
  s.choice!!.setOnScreen(OnScreen.ON);s.choice!!.pick(keyboard);s.swaps()
  assertTrue(s.showing);assertSame(keyboard,s.virtual)
 }
 @Test fun the_panel_switches_the_on_screen_controller_and_picks_another_for_this_game() {
  val port=FakePort();val s=playing(port)
  s.onScreen(OnScreen.OFF)
  assertFalse(s.showing);assertEquals(OnScreen.OFF,s.onScreen)
  // The virtual one let go first.
  assertEquals(0,port.commands("input").first().getJSONObject("state").getJSONArray("controllers").getJSONObject(0).getJSONObject("state").getInt("buttons"))
  val ps5=defaults().first{it.kind==Kind.PS5}
  s.pick(ps5)
  assertSame(ps5,s.virtual);assertFalse(s.showing)
  port.log.clear()
  s.onScreen(OnScreen.ON)
  assertTrue(s.showing)
  assertEquals(ControllerType.DUALSENSE.wire,port.commands("controllers").last().getJSONArray("arrivals").getJSONObject(0).getString("type"))
 }
 @Test fun back_from_the_editor_the_playing_controller_takes_its_saved_layout() {
  val port=FakePort();val s=playing(port)
  val edited=xbox.copy(name="Edited")
  s.refresh(listOf(edited))
  assertSame(edited,s.virtual)
  s.refresh(listOf(xbox.copy(id="other")))
  assertSame(edited,s.virtual)
 }
 @Test fun picture_in_picture_closes_the_gate_and_keeps_the_sound() {
  val port=FakePort();val s=playing(port)
  s.pip(true)
  assertFalse(s.allowed);assertTrue(port.log.contains("input false"));assertFalse(port.log.contains("mute true"))
  s.pip(false)
  assertTrue(s.allowed);assertEquals("input true",port.log.last())
 }
 @Test fun with_controller_keeps_the_touch_lane_separate() {
  val s=playing(FakePort())
  s.onScreen(OnScreen.BOTH);assertTrue(s.capture.source is Source.Virtual)
  s.choice!!.physicalConnected(7,ControllerType.DUALSENSE,Capabilities(motion=false,touchpad=false,rumble=true));s.swaps()
  assertTrue(s.showing);assertEquals(Source.Virtual(s.pad),s.capture.source)
  // Hiding touch changes only the touch lane.
  s.onScreen(OnScreen.AUTO);assertFalse(s.showing);assertEquals(Source.Physical(),s.capture.source)
  s.onScreen(OnScreen.BOTH);assertEquals(Source.Virtual(s.pad),s.capture.source)
 }
 @Test fun a_pad_with_the_layout_hidden_keeps_the_phones_gyro() {
  val s=playing(FakePort())
  s.choice!!.physicalConnected(7,ControllerType.XBOX,Capabilities(motion=false,touchpad=false,rumble=true));s.swaps()
  assertFalse(s.showing);assertFalse(s.padMotion);assertEquals(Source.Physical(),s.capture.source)
  s.pick(s.virtual!!.copy(gyro=GyroSetting(GyroMode.MOUSE)))
  assertFalse(s.showing);assertTrue(s.padMotion);assertEquals(Source.Physical(),s.capture.source)
  s.pick(s.virtual!!.copy(gyro=GyroSetting()))
  assertFalse(s.padMotion);assertEquals(Source.Physical(),s.capture.source)
 }
 @Test fun physical_play_routes_phone_aim_until_touch_play_resumes_or_the_stream_stops(){
  val ps5=defaults().first{it.kind==Kind.PS5}
  for(mode in listOf(GyroMode.STICK,GyroMode.MOTION)){
   val s=playing(FakePort(),ps5.copy(gyro=GyroSetting(mode)))
   assertTrue(s.showing);assertNull(s.capture.aim)
   s.choice!!.physicalConnected(7,ControllerType.XBOX,Capabilities(false,false,true));s.swaps()
   assertFalse(s.showing);assertTrue(s.padMotion);assertEquals(7 to s.pad,s.capture.aim)
   s.onScreen(OnScreen.OFF)
   assertEquals(7 to s.pad,s.capture.aim)
   s.onScreen(OnScreen.BOTH)
   assertTrue(s.showing);assertFalse(s.padMotion);assertNull(s.capture.aim)
   s.onScreen(OnScreen.AUTO)
   assertEquals(7 to s.pad,s.capture.aim)
   s.stopped()
   assertNull(s.capture.aim)
  }
 }
}
