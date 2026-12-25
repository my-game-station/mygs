package app.mygs.receiver

import kotlin.math.abs
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class AudioPollLevelTest {
 @Test fun pollsReadTheTrackAtMostOnceInTwoMilliseconds(){
  val level=AudioPollLevel()
  var reads=0
  repeat(20){poll->level.queuedNs(poll*100_000L,0){reads++;480}}
  assertEquals(1,reads)

  // At 2 ms a fresh read observes a different level than the estimate.
  assertEquals(5_000_000L,level.queuedNs(2_000_000L,0){reads++;240})
  assertEquals(2,reads)
 }

 @Test fun cachedTrackLevelDrainsAtTheSampleRate(){
  val level=AudioPollLevel()
  assertEquals(5_000_000L,level.queuedNs(0,0){240})

  // After 1.5 ms, 72 of the 240 frames have played, leaving exactly 3.5 ms.
  assertEquals(3_500_000L,level.queuedNs(1_500_000L,0){error("unexpected track read")})
 }

 @Test fun severalWritesAccumulateWithoutAnotherTrackRead(){
  val level=AudioPollLevel()
  assertEquals(0L,level.queuedNs(0,0){0})

  // Playback starts at 0.25 ms. All three writes fit before the track runs dry.
  level.written(24){250_000L}
  level.written(48){500_000L}
  level.written(96){1_500_000L}
  // 3.5 ms written, minus 1.65 ms already played.
  assertEquals(1_850_000L,level.queuedNs(1_900_000L,0){error("unexpected track read")})
 }

 @Test fun runDryTimeStaysAccurateWhilePcmMovesIntoTheTrack(){
  val level=AudioPollLevel()
  // A 10 ms track and 5 ms of waiting PCM run dry at 15 ms.
  assertEquals(15_000_000L,level.queuedNs(0,240){480})
  val firstPollNs=1_200_000L
  val beforeWrite=level.queuedNs(firstPollNs,240){error("unexpected track read")}
  assertTrue(abs(firstPollNs+beforeWrite-15_000_000L)<1_000_000L)

  // Move 2 ms to the track, then remove 1 ms from the PCM queue.
  level.written(96){error("the track cannot run dry before the next sample")}
  val nextPollNs=1_900_000L
  val afterWrite=level.queuedNs(nextPollNs,96){error("unexpected track read")}
  assertTrue(abs(nextPollNs+afterWrite-14_000_000L)<1_000_000L)
 }

 @Test fun elapsedTimeBeforeAWriteDoesNotDrainNewFramesOnAnEmptyTrack(){
  val level=AudioPollLevel()
  assertEquals(5_000_000L,level.queuedNs(0,240){0})
  assertEquals(5_000_000L,level.queuedNs(1_500_000L,240){error("unexpected track read")})

  level.written(240){1_600_000L}
  val nowNs=1_900_000L
  val queuedNs=level.queuedNs(nowNs,0){error("unexpected track read")}
  assertTrue(abs(nowNs+queuedNs-6_600_000L)<1_000_000L)
 }

 @Test fun aTrackResetRequiresAFreshSampleEvenWithinTwoMilliseconds(){
  val level=AudioPollLevel()
  assertEquals(10_000_000L,level.queuedNs(0,0){480})
  level.reset()
  assertEquals(0L,level.queuedNs(1_000_000L,0){0})
 }
}
