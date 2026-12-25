package app.mygs.receiver

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class VideoWatchdogTest {
 private val s=1_000_000_000L

 @Test fun idleUntilStarted(){assertNull(VideoWatchdog().check(100*s,0))}

 /** Video every half second, from half second [from] to [to], checking after each packet. */
 private fun video(w:VideoWatchdog,from:Int,to:Int,rendered:(Long)->Long={0}):Stall?{
  var result:Stall?=null
  for(t in from..to){val now=t*s/2;w.packet(now);result=w.check(now,rendered(now))}
  return result
 }

 @Test fun aStreamWhoseVideoNeverArrivesEndsAfterTenSeconds(){
  val w=VideoWatchdog();w.start(0,0)
  for(t in 1..10)w.audio(t*s)
  assertNull(w.check(9*s,0))
  assertEquals(Stall.NO_PACKETS,w.check(10*s,0))
 }

 @Test fun theFirstPacketAfterACaptureStatusIsReportedOnce(){
  val w=VideoWatchdog();w.start(0,0)
  assertFalse(w.packet(s))
  w.hold(0)
  assertTrue(w.packet(2*s))
  assertFalse(w.packet(3*s))
 }

 @Test fun aStillScreenWithAudioIsNotAStall(){
  val w=VideoWatchdog();w.start(0,0)
  assertNull(video(w,0,4){it/s+1})
  // The host stops sending video; audio goes on.
  for(t in 3..60){w.audio(t*s);assertNull(w.check(t*s,3))}
  // The picture timer starts again with the first packet after the silence, before its frame is rendered.
  w.packet(61*s);assertNull(w.check(61*s,3))
  assertNull(video(w,122,160){it/s})
 }

 @Test fun videoAndAudioBothSilentIsNoPackets(){
  val w=VideoWatchdog();w.start(0,0)
  assertNull(video(w,0,4){it/s+1})
  w.audio(2*s)
  assertNull(w.check(11*s,3))
  assertEquals(Stall.NO_PACKETS,w.check(12*s,3))
 }

 @Test fun aStillScreenWithAudioOffIsNotEndedButNoFirstPictureIs(){
  val w=VideoWatchdog();w.start(0,0,audioOff=true)
  assertNull(video(w,0,4){it/s+1})
  for(t in 3..60)assertNull(w.check(t*s,3))
  val v=VideoWatchdog();v.start(0,0,audioOff=true)
  assertNull(v.check(9*s,0))
  assertEquals(Stall.NO_PACKETS,v.check(10*s,0))
 }

 @Test fun packetsWithoutPictureIsNoKeyframe(){
  val w=VideoWatchdog();w.start(0,0)
  assertNull(video(w,0,19))
  assertEquals(Stall.NO_KEYFRAME,video(w,20,20))
 }

 @Test fun renderedFramesKeepItQuiet(){
  val w=VideoWatchdog();w.start(0,0)
  for(t in 1..60){w.packet(t*s/2);assertNull(w.check(t*s/2,t.toLong()))}
 }

 @Test fun pausedPictureTimerWaitsForTheSurface(){
  val w=VideoWatchdog();w.start(0,0)
  for(t in 1..40){w.packet(t*s/2);w.pause(t*s/2,0)}
  assertNull(w.check(20*s,0))
  assertNull(video(w,41,59))
  assertEquals(Stall.NO_KEYFRAME,video(w,60,60))
 }

 @Test fun reattachRestartsBothTimers(){
  val w=VideoWatchdog();w.start(0,5)
  w.start(8*s,5);assertNull(w.check(17*s,5))
  assertEquals(Stall.NO_PACKETS,w.check(18*s,5))
 }
 @Test fun aHeldCaptureIsNoStallUntilVideoArrives(){
  val w=VideoWatchdog();w.start(0,0)
  w.hold(0)
  assertNull(w.check(60*s,0))
  // Video without a picture keeps the hold, up to the host's first-picture wait counted from the hold.
  w.packet(61*s);assertNull(w.check(71*s,0))
  assertNull(w.check(119*s,0))
  assertEquals(Stall.NO_PACKETS,w.check(120*s,0))
 }

 @Test fun aGameStillStartingAfterAFewBlankFramesIsNotEnded(){
  val w=VideoWatchdog();w.start(0,0)
  w.hold(0)
  // The compositor's first frames, never shown, then nothing while the game starts; audio goes on.
  for(t in 2..4)w.packet(t*s/2)
  for(t in 3..40){w.audio(t*s);assertNull(w.check(t*s,0))}
  // The game draws: the hold ends with the first shown picture and the usual rules apply.
  assertNull(video(w,82,90){it/s})
  assertNull(w.check(54*s,46))
  assertEquals(Stall.NO_PACKETS,w.check(56*s,46))
 }

 @Test fun aNewFormatEndsTheHoldWithFreshTimers(){
  val w=VideoWatchdog();w.start(0,0)
  w.hold(0);assertNull(w.check(30*s,0))
  w.release(30*s);assertNull(w.check(39*s,0))
  assertEquals(Stall.NO_PACKETS,w.check(40*s,0))
  // Without a hold a new format changes nothing.
  val v=VideoWatchdog();v.start(0,0);v.release(5*s)
  assertEquals(Stall.NO_PACKETS,v.check(10*s,0))
 }

 @Test fun disconnectRetiresOnlyTheOldCapturesHold(){
  val w=VideoWatchdog()
  w.start(0,0)
  w.hold(s)
  w.stop()
  w.start(5*s,0)
  assertNull(w.check(14*s,0))
  assertEquals(Stall.NO_PACKETS,w.check(15*s,0))

  // A fresh status can precede the next attach and gets its own deadline.
  w.stop()
  w.hold(20*s)
  w.start(25*s,0)
  assertNull(w.check(35*s,0))
  assertTrue(w.packet(36*s))
  assertNull(w.check(139*s,0))
  assertEquals(Stall.NO_PACKETS,w.check(140*s,0))
 }

 @Test fun aHoldBeforeTheAttachReplyStays(){
  val w=VideoWatchdog();w.hold(0)
  w.start(5*s,0);assertNull(w.check(60*s,0))
 }

 @Test fun blankFramesLateInTheHoldDoNotExtendIt(){
  val w=VideoWatchdog();w.start(0,0);w.hold(0)
  // Blank frames at 100 s must not push the end past the host's wait.
  w.packet(100*s);assertNull(w.check(119*s,0))
  assertEquals(Stall.NO_PACKETS,w.check(120*s,0))
 }
 /** Android's frame-rendered notices stop while the decoder still puts out every frame (TV emulator, 19 Dec 2026):
  * the stream shows pictures, so it is no stall and never "the picture never started". */
 @Test fun decodedFramesWithoutRenderedNoticesKeepItQuiet(){
  val w=VideoWatchdog()
  fun reading(t:Int)=ReceiverTelemetry(renderedFrames=50,droppedFrames=0,bitrateBitsPerSecond=null,queuedBytes=0,audioUnderflows=0,
   decoderResets=0,decoderInputUnavailable=0,gatedVideoFrames=0,transportLatencyMs=null,decodedFrames=t.toLong())
  w.start(0,VideoWatchdog.pictures(reading(0)))
  for(t in 1..120){val now=t*s/2;w.packet(now);w.audio(now);assertNull(w.check(now,VideoWatchdog.pictures(reading(t))))}
 }
}
