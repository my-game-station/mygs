package app.mygs.core.stream

import org.junit.Assert.assertEquals
import org.junit.Test

/** A session that fails with a known end reason shows the table's words only, never the transport's text. */
class SessionErrorWordsTest {
 @Test fun a_closed_by_mygs_end_shows_no_raw_connection_text(){
  val p=TestPlayer().playing()
  p.sessionError(p.gen,"closed by peer: connection ended (code 0)","closed-by-mygs")
  val ended=p.phase as Phase.Ended
  assertEquals("Closed from MyGS",ended.message)
  assertEquals(EndTone.NEUTRAL,ended.tone)
 }

 @Test fun an_unknown_reason_still_says_the_connection_was_lost(){
  val p=TestPlayer().playing()
  p.sessionError(p.gen,"closed by peer: connection ended (code 0)",null)
  assertEquals("The connection to ${TestPlayer.HOST.name} was lost",(p.phase as Phase.Ended).message)
 }
}
