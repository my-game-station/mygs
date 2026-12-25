package app.mygs.receiver

import org.junit.Assert.*
import org.junit.Test

class FramePacerTest {
 // Refresh every 10 000 ns from 0; refreshes are cut at 2 000, 12 000, 22 000 and so on.
 private val period=10_000L
 @Test fun twoFramesInOneRefreshGetOneRefreshEach(){
  val pacer=FramePacer(1)
  assertEquals(2_000L,pacer.slot(3_000,0,period))
  assertEquals(12_000L,pacer.slot(9_000,0,period))
  // The next refresh's own frame queues behind the waiting one, no deeper than one frame.
  assertEquals(22_000L,pacer.slot(13_000,10_000,period))
 }
 @Test fun anEmptyRefreshLeavesNoDelayBehind(){
  val pacer=FramePacer(1)
  assertEquals(2_000L,pacer.slot(3_000,0,period))
  assertEquals(22_000L,pacer.slot(25_000,20_000,period))
  // The feed jitters: a refresh time 50 ns late still opens a new refresh.
  assertEquals(32_050L,pacer.slot(33_000,30_050,period))
 }
 @Test fun fallingBehindReplacesTheLastWaitingFrameAndStaysBounded(){
  val one=FramePacer(1)
  assertEquals(listOf(2_000L,12_000L,12_000L,12_000L),listOf(3_000L,4_000L,5_000L,6_000L).map{one.slot(it,0,period)})
  val two=FramePacer(2)
  assertEquals(listOf(2_000L,12_000L,22_000L,22_000L),listOf(3_000L,4_000L,5_000L,6_000L).map{two.slot(it,0,period)})
  // A refresh rate change must not leave a release time far ahead of the screen.
  assertEquals(8_400L,two.slot(4_500,4_000,2_000))
 }
 @Test fun aLostVsyncFeedFallsBackAndRecoversClean(){
  val pacer=FramePacer(1)
  assertEquals(2_000L,pacer.slot(3_000,0,period))
  assertNull(pacer.slot(20_001,0,period));assertFalse(pacer.live(20_001,0,period))
  assertNull(pacer.slot(3_000,0,0))
  assertTrue(pacer.live(20_000,0,period))
  assertEquals(2_000L,pacer.slot(3_000,0,period))
 }
 // The adaptive target, at a 100 Hz screen: a frame decoded 3 ms into refresh k is shown from k*P+2 ms.
 private val P=10_000_000L
 private fun at(k:Long,ms:Long=3)=k*P+ms*1_000_000L
 private fun FramePacer.frame(t:Long)=checkNotNull(slot(t,Math.floorDiv(t,P)*P,P))
 /** A burst of three in refresh 0 leaves two frames waiting behind each one-per-refresh frame that follows. */
 private fun FramePacer.standingTwo(){frame(at(0,3));frame(at(0,4));frame(at(0,5));assertEquals(2,waiting)}
 @Test fun aQueueStandingAboveTargetShedsOneFrameAfterASecond(){
  val pacer=FramePacer(2).apply{frameNs=P}
  pacer.standingTwo()
  // Just under a second above target: still two waiting.
  for(k in 1L..100L)assertEquals((k+2)*P+2_000_000,pacer.frame(at(k)))
  assertEquals(0L,pacer.sheds)
  // A second on: this frame replaces the waiting one, and the queue stays one deep.
  assertEquals(102*P+2_000_000,pacer.frame(at(101)))
  assertEquals(1L,pacer.sheds);assertEquals(1,pacer.waiting)
  for(k in 102L..400L)pacer.frame(at(k))
  assertEquals(1L,pacer.sheds);assertEquals(1,pacer.waiting);assertEquals(1,pacer.target)
 }
 @Test fun aJitterRepeatRaisesTheTargetAndACleanRunLowersIt(){
  val pacer=FramePacer(2).apply{frameNs=P}
  for(k in 0L..9L)pacer.frame(at(k))
  assertEquals(1,pacer.target)
  // Refresh 10 had no frame: the screen repeated one.
  pacer.frame(at(11))
  assertEquals(2,pacer.target);assertEquals(1L,pacer.raises)
  // At target 2 a two-deep queue is kept: no frame is dropped for two seconds.
  pacer.frame(at(12));pacer.frame(at(12,4));pacer.frame(at(12,5))
  for(k in 13L..212L)pacer.frame(at(k))
  assertEquals(2,pacer.waiting);assertEquals(0L,pacer.sheds)
  // Ten clean seconds from the repeat lower the target; a second later the extra frame is shed.
  for(k in 213L..1010L)pacer.frame(at(k))
  assertEquals(2,pacer.target)
  pacer.frame(at(1011))
  assertEquals(1,pacer.target)
  for(k in 1012L..1200L)pacer.frame(at(k))
  assertEquals(1L,pacer.sheds);assertEquals(1,pacer.waiting)
 }
 @Test fun aSlowerStreamOrAPauseIsNotJitter(){
  // 50 fps on 100 Hz: every other refresh is empty by design.
  val half=FramePacer(2).apply{frameNs=2*P}
  for(k in 0L..400L step 2)half.frame(at(k))
  assertEquals(1,half.target)
  // A frame missing from that cadence is jitter.
  half.frame(at(404))
  assertEquals(2,half.target)
  // A second without frames (a loading screen) is a pause.
  val paused=FramePacer(2).apply{frameNs=P}
  for(k in 0L..9L)paused.frame(at(k))
  for(k in 110L..120L)paused.frame(at(k))
  assertEquals(1,paused.target);assertEquals(0L,paused.raises)
 }
}
