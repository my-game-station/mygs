package app.mygs.receiver
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
class ControllerLaneTest {
 private val id = stableIdentity("install-1", "phone-pad")
 private val caps = Capabilities(motion = true, touchpad = false, rumble = true)
 private fun reply(kind: String) = JSONObject().put("emulators", JSONArray().put(JSONArray().put(0).put(kind)))
 @Test fun arrival_matches_host_contract() {
  val msg = ControllerLane(id).arrive(ControllerType.DUALSENSE_EDGE, caps)
  assertEquals("controllers", msg.getString("type"))
  val a = msg.getJSONArray("arrivals").getJSONObject(0)
  assertEquals(setOf("slot", "generation", "type", "identity", "capabilities", "raw"), a.keys().asSequence().toSet())
  assertEquals(0, a.getInt("slot")); assertEquals(1L, a.getLong("generation"))
  assertEquals("dualsense_edge", a.getString("type"))
  assertTrue(a.getString("identity").matches(Regex("[0-9a-f]{64}")))
  assertTrue(a.isNull("raw") && a.has("raw"))
  val c = a.getJSONObject("capabilities")
  assertEquals(setOf("motion", "touchpad", "rumble", "trigger_rumble", "lights", "battery", "paddles"), c.keys().asSequence().toSet())
  assertTrue(c.getBoolean("motion")); assertFalse(c.getBoolean("touchpad")); assertEquals(0, c.getInt("paddles"))
 }
 @Test fun swap_keeps_identity_and_raises_generation() {
  val lane = ControllerLane(id)
  val a = lane.arrive(ControllerType.XBOX, caps).getJSONArray("arrivals").getJSONObject(0)
  val b = lane.arrive(ControllerType.GENERIC, caps).getJSONArray("arrivals").getJSONObject(0)
  assertEquals(a.getString("identity"), b.getString("identity")); assertEquals(2L, b.getLong("generation"))
 }
 @Test fun snapshots_wait_for_the_reply() {
  val lane = ControllerLane(id); val state = JSONObject().put("buttons", 1)
  assertEquals(0, lane.controllers(state).length())
  lane.arrive(ControllerType.XBOX, caps)
  assertEquals(0, lane.controllers(state).length())
  lane.accepted(reply("xbox"))
  val s = lane.controllers(state).getJSONObject(0)
  assertEquals(0, s.getInt("slot")); assertEquals(1L, s.getLong("generation")); assertEquals(1, s.getJSONObject("state").getInt("buttons"))
  lane.arrive(ControllerType.GENERIC, caps) // a swap waits for its own reply too
  assertEquals(0, lane.controllers(state).length())
  lane.accepted(reply("plain")); assertEquals(2L, lane.controllers(state).getJSONObject(0).getLong("generation"))
  lane.leave(); assertEquals(0, lane.controllers(state).length())
 }
 @Test fun emulator_comes_from_the_reply() {
  val lane = ControllerLane(id); assertNull(lane.emulator)
  lane.arrive(ControllerType.XBOX, caps); lane.accepted(reply("xbox")); assertEquals("xbox", lane.emulator)
  lane.accepted(JSONObject()); assertNull(lane.emulator)
 }
 @Test fun bad_identity_is_refused() {
  for (bad in listOf("", "ab", "A".repeat(64), "g".repeat(64))) try { ControllerLane(bad); fail(bad) } catch (_: IllegalArgumentException) {}
 }
 @Test fun stable_identity_is_sha256_hex() {
  assertEquals("783dae02b9bf10f18f48ca57878cc0bce1f88ad99c4392109ad7587b3656f830", id)
  assertNotEquals(id, stableIdentity("install-1", "other"))
 }
}
