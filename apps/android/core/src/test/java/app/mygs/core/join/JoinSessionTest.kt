package app.mygs.core.join

import app.mygs.core.virtual.Control
import app.mygs.core.virtual.ControllerChoice.Active
import app.mygs.core.virtual.GyroSetting
import app.mygs.core.virtual.Kind
import app.mygs.core.virtual.Send
import app.mygs.core.virtual.VirtualController
import app.mygs.receiver.Capabilities
import app.mygs.receiver.ControllerLane
import app.mygs.receiver.ControllerType
import app.mygs.receiver.PadBit
import app.mygs.receiver.stableIdentity
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

private class FakeAttach : AttachNative {
 val commands = mutableListOf<JSONObject>(); val inputs = mutableListOf<JSONObject>(); val events = ArrayDeque<String>(); var closed = 0
 override fun command(json: String) { commands += JSONObject(json) }
 override fun input(json: String) { inputs += JSONObject(json) }
 override fun poll(): String? = events.removeFirstOrNull()
 override fun close() { closed++ }
}

class JoinSessionTest {
 private val identity = stableIdentity("install", "phone-controller")
 private val native = FakeAttach()
 private val feedback = mutableListOf<JSONObject>()
 private val join = JoinSession(native, ControllerLane(identity)) { feedback += it }
 private val mixed = VirtualController("mixed", "Mixed", Kind.XBOX, listOf(
  Control.Button("a", 0.8f, 0.6f, send = Send.SOUTH), Control.Key("k", 0.2f, 0.2f, evdev = 30, label = "A"), Control.MouseArea("m", 0.5f, 0.5f)), GyroSetting())

 private fun event(json: String) { native.events.addLast(json); join.poll() }
 private fun seated() { event("""{"event":"joined"}"""); event("""{"event":"reply","command":"arrive","ok":true,"admitted":[[0,"xbox"]]}""") }
 private fun pressed(buttons: Int) = JSONObject().put("buttons", buttons)
 /** What InputCapture.snapshot(lane) gives: keys and mouse too, the pad in controllers[]. */
 private fun snapshot(buttons: Int) = JSONObject().put("keyboard_keys", JSONArray().put(30)).put("mouse_delta", JSONArray().put(5).put(5))
  .put("controllers", join.lane.controllers(pressed(buttons)))

 @Test fun join_strips_keys() {
  join.join(Active.Virtual(mixed), mixed)
  assertFalse(join.virtual!!.hasKeyboardOrMouse())
  seated()
  val arrival = native.commands.single()
  assertEquals("arrive", arrival.getString("type"))
  assertEquals("xbox", arrival.getJSONArray("arrivals").getJSONObject(0).getString("type"))
  join.input(snapshot(1))
  val sent = native.inputs.last()
  assertEquals(setOf("controllers"), sent.keys().asSequence().toSet())
  assertEquals(1, sent.getJSONArray("controllers").getJSONObject(0).getJSONObject("state").getInt("buttons"))
 }

 @Test fun a_joined_controllers_guide_never_reaches_the_host() {
  join.join(Active.Virtual(mixed), mixed); seated()
  join.input(snapshot((1 shl PadBit.GUIDE) or 1))
  assertEquals(1, native.inputs.last().getJSONArray("controllers").getJSONObject(0).getJSONObject("state").getInt("buttons"))
 }

 @Test fun swap_departs_then_arrives() {
  join.padAdded(7, ControllerType.DUALSENSE, pad)
  join.join(Active.Virtual(mixed), mixed); seated()
  join.swap(Active.Physical(7, ControllerType.DUALSENSE), mixed)
  val (first, depart, second) = native.commands
  assertEquals("depart", depart.getString("type"))
  assertEquals("[[0,1]]", depart.getJSONArray("departures").toString())
  val a = first.getJSONArray("arrivals").getJSONObject(0); val b = second.getJSONArray("arrivals").getJSONObject(0)
  assertEquals(listOf(0, 1L, "xbox"), listOf(a.getInt("slot"), a.getLong("generation"), a.getString("type")))
  assertEquals(listOf(0, 2L, "dualsense"), listOf(b.getInt("slot"), b.getLong("generation"), b.getString("type")))
  assertEquals(identity, b.getString("identity")); assertEquals(a.getString("identity"), b.getString("identity"))
  assertNull(join.virtual)
  // Feedback for the departed controller no longer plays.
  event("""{"event":"feedback","kind":"rumble","strong":1,"weak":1,"duration_ms":10,"slot":0,"controller_generation":1}""")
  assertTrue(feedback.isEmpty())
 }

 private val pad = Capabilities(motion = true, touchpad = true, rumble = true)
 private fun types() = native.commands.map { it.getString("type") }

 @Test fun a_pad_connecting_takes_over_and_going_away_brings_the_virtual_one_back() {
  join.join(Active.Virtual(mixed), mixed); seated()
  join.padAdded(7, ControllerType.DUALSENSE, pad)
  assertEquals(Active.Physical(7, ControllerType.DUALSENSE), join.pick)
  assertEquals(listOf("arrive", "depart", "arrive"), types())
  assertEquals("[[0,1]]", native.commands[1].getJSONArray("departures").toString())
  assertEquals("dualsense", native.commands[2].getJSONArray("arrivals").getJSONObject(0).getString("type"))
  join.padGone(7)
  assertTrue(join.pick is Active.Virtual)
  assertEquals(listOf("arrive", "depart", "arrive", "depart", "arrive"), types())
  assertEquals("[[0,2]]", native.commands[3].getJSONArray("departures").toString())
  assertEquals(3L, native.commands[4].getJSONArray("arrivals").getJSONObject(0).getLong("generation"))
 }

 @Test fun a_virtual_picked_while_a_pad_is_connected_stays() {
  join.padAdded(7, ControllerType.DUALSENSE, pad)
  join.join(Active.Virtual(mixed), mixed); seated()
  assertTrue(join.pick is Active.Virtual)
  join.padAdded(8, ControllerType.XBOX, pad)
  assertEquals(listOf("arrive"), types())
 }

 @Test fun a_same_kind_virtual_swap_does_not_reseat() {
  join.join(Active.Virtual(mixed), mixed); seated()
  val other = mixed.copy(id = "other", name = "Other")
  join.swap(Active.Virtual(other), other)
  assertEquals(listOf("arrive"), types())
  assertEquals("other", join.virtual!!.id)
 }

 @Test fun focus_loss_releases_and_return_replays_nothing() {
  join.join(Active.Virtual(mixed), mixed); seated()
  join.input(snapshot(1)); join.background()
  assertEquals(0, native.inputs.last().getJSONArray("controllers").getJSONObject(0).getJSONObject("state").getInt("buttons"))
  val count = native.inputs.size
  join.foreground()
  assertEquals(count, native.inputs.size)
 }

 @Test fun background_sends_neutral_first() {
  join.join(Active.Virtual(mixed), mixed); seated()
  join.input(snapshot(1))
  join.background()
  val neutral = native.inputs.last().getJSONArray("controllers").getJSONObject(0)
  assertEquals(1L, neutral.getLong("generation")); assertEquals(0, neutral.getJSONObject("state").getInt("buttons"))
  val count = native.inputs.size
  join.input(snapshot(1))
  assertEquals(count, native.inputs.size)
  join.foreground(); join.input(snapshot(1))
  assertEquals(count + 1, native.inputs.size)
 }

 @Test fun ended_closes_quietly() {
  join.join(Active.Virtual(mixed), mixed); seated()
  event("""{"event":"feedback","kind":"rumble","strong":1,"weak":1,"duration_ms":10,"slot":0,"controller_generation":1}""")
  assertEquals(1, feedback.size)
  event("""{"event":"ended"}""")
  assertEquals(JoinState.Ended(null), join.state)
  assertEquals(1, native.closed)
  join.leave(); assertEquals(1, native.closed)
 }

 @Test fun a_refusal_fails_with_its_words() {
  join.join(Active.Virtual(mixed), mixed)
  event("""{"event":"failed","code":"screen"}""")
  assertEquals(JoinState.Ended("This phone shows the game; play from the stream"), join.state)
  assertEquals(1, native.closed)
 }
}
