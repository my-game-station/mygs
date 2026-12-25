package app.mygs.core.join

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class RosterTest {
 @Test fun idle_roster_has_no_game() {
  val r = parseRoster(JSONObject("""{"state":"idle"}"""))!!
  assertFalse(r.running); assertNull(r.game); assertNull(r.instance); assertFalse(r.joinable)
 }
 @Test fun running_roster_is_joinable_unless_this_phone_shows_it() {
  val json = """{"state":"running","instance":"abc","game":"Astro Bot","host":"GamingPc","screen":"TV","screen_yours":false,"joined":false,
   "players":[{"player":1,"family":"dualsense","device":"TV","yours":false,"host":false}],"roster":3}"""
  val r = parseRoster(JSONObject(json))!!
  assertTrue(r.joinable); assertEquals("abc", r.instance); assertEquals("Astro Bot", r.game); assertEquals("GamingPc", r.host)
  assertEquals(listOf(RosterPlayer(1, "dualsense", "TV", yours = false, host = false)), r.players)
  assertFalse(parseRoster(JSONObject(json.replace("\"screen_yours\":false", "\"screen_yours\":true")))!!.joinable)
  assertFalse(r.local); assertTrue(parseRoster(JSONObject(json.replace("\"roster\":3", "\"roster\":3,\"local\":true")))!!.local)
 }
 @Test fun running_without_an_instance_or_unknown_state_is_not_a_roster() {
  assertNull(parseRoster(JSONObject("""{"state":"running"}""")))
  assertNull(parseRoster(JSONObject("""{"state":"later"}""")))
 }
}
