package app.mygs.receiver
import org.junit.Assert.*
import org.junit.Test
class SharedMediaClockTest {
 @Test fun commonOriginPreservesDifferentTrackStartTimes(){val c=SharedMediaClock();val audio=c.target(10_000_000,1_000_000_000);val video=c.target(0,1_001_000_000);assertEquals(10_000_000L,audio-video)}
 @Test fun audioPlaybackClockSchedulesVideoWithoutFixedSkewCompensation(){val c=SharedMediaClock();val position=SharedMediaClock.AudioPosition(50_000_000,4800,2_000_000_000);assertEquals(2_050_000_000,c.target(200_000_000,2_000_000_000,position))}
 @Test fun resetDoesNotCarryPreviousAttachmentAnchor(){val c=SharedMediaClock();c.target(1_000_000,1_000_000_000);c.reset();assertEquals(5_020_000_000,c.target(100,5_000_000_000))}
 @Test fun invalidFutureAndStaleTimesAreBounded(){val c=SharedMediaClock();c.target(0,1_000_000_000);try{c.target(1_000_000_000,1_000_000_000);fail()}catch(_:IllegalArgumentException){};assertTrue(c.tooLate(0,101_000_000));assertFalse(c.tooLate(0,50_000_000))}
 @Test fun startupRendezvousDropsPrerollInsteadOfAddingFixedAudioPadding(){val c=SharedMediaClock();c.startAt(300_000_000,1_000_000_000);assertEquals(1_020_000_000,c.target(300_000_000,1_000_000_000));assertTrue(c.tooLate(c.target(0,1_000_000_000),1_000_000_000))}
 @Test fun frozenAudioHeadDoesNotKeepMovingNewAudioIntoTheFuture(){val h=PlaybackHeadClock();val first=h.position(0,4800,5000,1_000_000_000)!!;val stalled=h.position(0,4800,5000,2_000_000_000)!!;assertEquals(first.localNs,stalled.localNs);assertEquals(1_100_000_000L,stalled.target(200_000_000));h.reset();assertNull(h.position(0,0,0,3_000_000_000))}
 @Test fun audioFeedingDoesNotWaitForHardwarePresentationLatency(){val c=SharedMediaClock();c.startAt(0,1_000_000_000);val futureHardware=SharedMediaClock.AudioPosition(0,0,1_150_000_000);assertEquals(1_025_000_000L,c.audioWriteTarget(5_000_000,1_000_000_000));assertEquals(1_155_000_000L,c.target(5_000_000,1_000_000_000,futureHardware))}
 @Test fun timestampsBeyondOneDayRemainValidAndArithmeticDoesNotWrap(){val c=SharedMediaClock();assertEquals(1_020_000_000L,c.target(90_000_000_000_000L,1_000_000_000L));val near=SharedMediaClock();assertEquals(1_020_000_000L,near.target(Long.MAX_VALUE-5_000_000,1_000_000_000));assertEquals(300_000_000_000_000L,MediaTimes.framesToNs(14_400_000_000L))}
 @Test fun playbackHeadAndTimestampExtendAcrossUnsignedWrap(){val h=PlaybackHeadCounter();assertEquals(4_294_967_200L,h.sample(-96));assertEquals(4_294_967_346L,h.sample(50));assertEquals(4_294_967_306L,h.timestamp(10,4_294_967_346));h.reset();assertEquals(0L,h.sample(0));assertNull(h.timestamp(-1,0))}
 @Test fun delayedFirstVideoDoesNotExpireLegitimateStartingSession(){val r=MediaRendezvous();for(seconds in 0..30){r.audioAvailable(seconds*1_000_000_000L);assertNull(r.origin())};r.video(30_000_000_000L);assertEquals(30_000_000_000L,r.origin());r.reset();assertNull(r.origin())}
 @Test fun validSourceCanFollowSlowerLocalAudioPresentation(){
  val c=SharedMediaClock();c.startAt(0,1_000_000_000)
  // Captured phone failure: source lead100ms, local audio projection265ms.
  val position=SharedMediaClock.AudioPosition(0,0,1_165_000_000)
  assertEquals(1_265_000_000L,c.target(100_000_000,1_000_000_000,position))
 }
 @Test fun audioProjectionCannotHideAnInvalidFutureSourceTimestamp(){
  val c=SharedMediaClock();c.startAt(0,1_000_000_000)
  val position=SharedMediaClock.AudioPosition(0,48000,1_000_000_000)
  try{c.target(1_000_000_000,1_000_000_000,position);fail("Invalid source horizon accepted because audio projection was near now")}catch(_:IllegalArgumentException){}
 }
 @Test fun observingIngressProjectionDoesNotChangeAudioMasterScheduling(){
  val c=SharedMediaClock();c.startAt(0,1_000_000_000)
  val position=SharedMediaClock.AudioPosition(0,0,1_100_000_000)
  val target=c.target(10_000_000,1_000_000_000,position)
  assertEquals(80_000_000L,target-c.audioWriteTarget(10_000_000,1_000_000_000))
  assertEquals(target,c.target(10_000_000,1_000_000_000,position))
 }

}
