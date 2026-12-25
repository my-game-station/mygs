package app.mygs.receiver

import org.junit.Assert.*
import org.junit.Test

class AudioCushionTest {
 private val ms=1_000_000L
 /** Started at the target; returns the time. */
 private fun settled(c:AudioCushion,base:Int):Long {
  assertTrue(c.admit(1*ms,base,0))
  assertTrue(c.admit(3_001*ms,base,0))
  return 3_001*ms
 }
 @Test fun underrunSizesTargetToTheStall(){
  val c=AudioCushion(960,3840)
  val t=settled(c,960)
  assertTrue(c.admit(t+40*ms,0,1)) // 40 ms stall, track ran dry
  assertEquals((40+5)*48,c.targetFrames)
 }
 @Test fun outageLongerThanMaxDoesNotRaise(){
  val c=AudioCushion(960,3840)
  val t=settled(c,960);c.admit(t+2_000*ms,0,1)
  assertEquals(960,c.targetFrames)
 }
 @Test fun aBurstInTheFirstSecondRaisesAtMostTwiceThenStepsDown(){
  val c=AudioCushion(720,2400)
  c.admit(1*ms,720,0)
  var t=1*ms;var underruns=0
  // A 30 ms receiver stall at start, then the track running dry every 10 ms for 1 s.
  t+=30*ms;underruns++;c.admit(t,0,underruns)
  assertEquals(1L,c.raises)
  while(t<1_000*ms){t+=10*ms;underruns++;c.admit(t,0,underruns)}
  assertTrue(c.raises in 1L..2L)
  val raised=c.targetFrames
  assertTrue(raised>720)
  repeat(3000){t+=100*ms;c.admit(t,raised,underruns)}
  assertEquals(720,c.targetFrames)
 }
 @Test fun underrunsInABurstRaiseOnce(){
  val c=AudioCushion(720,2400)
  var t=settled(c,720)
  repeat(10){i->t+=30*ms;c.admit(t,0,i+1)} // 10 underruns within 300 ms
  assertEquals(1L,c.raises)
  assertEquals((30+5)*48,c.targetFrames)
 }
 @Test fun burstIsTrimmedOnceBackToTarget(){
  val c=AudioCushion(960,3840)
  c.admit(1*ms,960,0)
  assertFalse(c.admit(2*ms,960+960+48,0)) // above target+20 ms: cut
  assertFalse(c.admit(3*ms,960+6*48,0)) // still above target+5 ms
  assertTrue(c.admit(4*ms,960+4*48,0)) // back near target
  assertTrue(c.admit(5*ms,960+10*48,0)) // ordinary jitter is kept
 }
 @Test fun cleanRunLowersTargetTowardsBase(){
  val c=AudioCushion(960,3840)
  var t=settled(c,960);t+=40*ms;c.admit(t,0,1)
  val raised=c.targetFrames
  repeat(300){t+=100*ms;c.admit(t,raised,1)}
  assertTrue(c.targetFrames<raised)
  assertTrue(c.targetFrames>=960)
 }
 @Test fun aRaisedTargetStepsDownWhileTheQueueRunsLow(){
  // The phone held about 15 ms queued with a 50 ms target, so the target never came down.
  val c=AudioCushion(720,2400)
  var t=settled(c,720);t+=45*ms;c.admit(t,0,1)
  assertEquals(50*48,c.targetFrames)
  repeat(300){t+=100*ms;c.admit(t,15*48,1)}
  assertTrue(c.targetFrames<50*48)
  repeat(3000){t+=100*ms;c.admit(t,15*48,1)}
  assertEquals(720,c.targetFrames)
 }
 @Test fun anUnderrunAfterLoweringKeepsTheRaisedTargetForTheStream(){
  val c=AudioCushion(720,2400)
  var t=settled(c,720);t+=40*ms;c.admit(t,0,1)
  val raised=c.targetFrames
  repeat(400){t+=100*ms;c.admit(t,raised,1)}
  val lowered=c.targetFrames
  assertTrue(lowered<raised);assertEquals(720,c.floorFrames)
  // Lowering ran the track dry: the raised level is the floor from now on.
  t+=30*ms;c.admit(t,0,2)
  val needed=c.targetFrames
  assertEquals(maxOf(lowered+5*48,35*48),needed);assertEquals(needed,c.floorFrames)
  repeat(3000){t+=100*ms;c.admit(t,needed,2)}
  assertEquals(needed,c.targetFrames)
  // A new stream starts from the base again.
  c.reset();assertEquals(720,c.floorFrames);assertEquals(720,c.targetFrames)
 }
}
