package app.mygs.receiver

import org.junit.Assert.*
import org.junit.Test

class LatencyProfileTest {
 @Test fun profilesMapToCushionFrames(){
  assertEquals(720 to 2400,LatencyProfile.LOW.baseFrames to LatencyProfile.LOW.maxFrames)
  assertEquals(960 to 3840,LatencyProfile.BALANCED.baseFrames to LatencyProfile.BALANCED.maxFrames)
  assertEquals(1920 to 5760,LatencyProfile.QUALITY.baseFrames to LatencyProfile.QUALITY.maxFrames)
 }
 @Test fun unknownIdFallsBackToBalanced(){
  assertEquals(LatencyProfile.BALANCED,LatencyProfile.parse(null))
  assertEquals(LatencyProfile.BALANCED,LatencyProfile.parse("turbo"))
  assertEquals(LatencyProfile.LOW,LatencyProfile.parse("low"))
  assertEquals(LatencyProfile.QUALITY,LatencyProfile.parse("quality"))
 }
 @Test fun everyProfileFitsTheTrackCapacity(){
  LatencyProfile.entries.forEach{AudioCushion(it.baseFrames,it.maxFrames);assertTrue(it.maxFrames<=LatencyProfile.CAPACITY_FRAMES)}
 }
}
