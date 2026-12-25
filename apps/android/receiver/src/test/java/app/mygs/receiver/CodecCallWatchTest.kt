package app.mygs.receiver

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class CodecCallWatchTest {
 private val ms=1_000_000L

 @Test fun oneCallOpenForTwoSecondsHangs(){
  val w=CodecCallWatch();w.enter(1_000*ms)
  assertFalse(w.hung(2_999*ms))
  assertTrue(w.hung(3_000*ms))
 }
 @Test fun manyShortCallsNeverHang(){
  val w=CodecCallWatch()
  for(t in 0L until 10_000L step 5){w.enter(t*ms);assertFalse(w.hung(t*ms+4*ms));w.exit();assertFalse(w.hung(t*ms+3_000*ms))}
 }
 @Test fun idleNeverHangs(){
  val w=CodecCallWatch();assertFalse(w.open);assertFalse(w.hung(Long.MAX_VALUE))
  w.enter(0);w.exit();assertFalse(w.hung(60_000*ms))
 }
 @Test fun aCallAtAnyClockValueCounts(){
  // nanoTime may be negative or zero.
  val w=CodecCallWatch();w.enter(-5_000*ms);assertTrue(w.open);assertTrue(w.hung(-3_000*ms))
  w.enter(0);assertFalse(w.hung(1_999*ms));assertTrue(w.hung(2_000*ms))
 }
 @Test fun eachMarkedStepGetsItsOwnLimit(){
  // A call that tries several decoders and configures: only one step that blocks for the limit counts.
  val w=CodecCallWatch();w.enter(0)
  for(t in 1_500L..9_000L step 1_500){assertFalse(w.hung(t*ms));w.mark(t*ms)}
  assertTrue(w.hung(11_000*ms))
  // Between calls a mark opens nothing.
  w.exit();w.mark(20_000*ms);assertFalse(w.open);assertFalse(w.hung(60_000*ms))
 }
}
