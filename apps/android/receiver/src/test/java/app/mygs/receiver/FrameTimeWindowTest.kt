package app.mygs.receiver
import org.junit.Assert.*
import org.junit.Test
class FrameTimeWindowTest {
 private fun fill(w:FrameTimeWindow,gapsMs:List<Long>){var t=1_000_000_000L;w.add(t);for(g in gapsMs){t+=g*1_000_000;w.add(t)}}
 @Test fun steadyFramesHaveTheirOwnRateAndNoSpike(){
  val w=FrameTimeWindow();fill(w,List(100){16L})
  assertEquals(62.5,w.lowFps()!!,0.01);assertEquals(16.0,w.worstMs()!!,0.001)
 }
 @Test fun oneSlowFrameInAHundredIsTheOnePercentLow(){
  val w=FrameTimeWindow();fill(w,List(99){16L}+50L)
  // 100 gaps: nearest rank 99 is still 16 ms; two slow ones reach the 1% tail.
  assertEquals(62.5,w.lowFps()!!,0.01);assertEquals(50.0,w.worstMs()!!,0.001)
  val v=FrameTimeWindow();fill(v,List(98){16L}+listOf(50L,40L))
  assertEquals(25.0,v.lowFps()!!,0.01)
 }
 @Test fun tooFewFramesAreNotReportedAndOldOnesFallOut(){
  val w=FrameTimeWindow(capacity=50,minimum=30);fill(w,List(10){16L})
  assertNull(w.lowFps());assertEquals(16.0,w.worstMs()!!,0.001)
  fill(w,listOf(200L)+List(60){16L});assertEquals(50,w.framesMs().size)
  assertEquals(16.0,w.worstMs()!!,0.001) // the 200 ms gap left the window
  w.clear();assertNull(w.worstMs())
 }
 @Test fun aTimeThatDoesNotAdvanceAddsNothing(){
  val w=FrameTimeWindow();w.add(5_000);w.add(5_000);w.add(4_000);assertNull(w.worstMs())
 }
}
