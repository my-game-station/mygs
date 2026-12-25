package app.mygs.core.library

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class FindGateTest {
 @Test fun a_search_turned_away_while_one_runs_keeps_the_minute_free(){
  var now=0L;val gate=FindGate{now}
  assertTrue(gate.begin("h"))
  now=1_500_000_000L
  // The network changed while the old search runs.
  gate.clear()
  assertFalse(gate.begin("h"))
  gate.end("h")
  now=6_000_000_000L
  assertTrue(gate.begin("h"))
 }

 @Test fun one_search_a_minute_unless_forced(){
  var now=0L;val gate=FindGate{now}
  assertTrue(gate.begin("h"));gate.end("h")
  now=FindGate.MINUTE_NS-1
  assertFalse(gate.begin("h"))
  assertTrue(gate.begin("other"));gate.end("other")
  assertTrue(gate.begin("h",force=true));gate.end("h")
  now+=FindGate.MINUTE_NS
  assertTrue(gate.begin("h"))
 }
}
