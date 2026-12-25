package app.mygs.receiver

import org.junit.Assert.*
import org.junit.Test

class VideoDecoderChoiceTest {
 private val decoders=listOf("c2.qti.hevc.decoder" to false,"c2.android.hevc.decoder" to true)
 @Test fun autoKeepsThePlatformPick(){
  assertEquals("c2.qti.hevc.decoder",VideoDecoderChoice.pick("auto",decoders.reversed(),"c2.qti.hevc.decoder"))
 }
 @Test fun softwareAndHardwareTakeTheFirstOfTheirKind(){
  assertEquals("c2.android.hevc.decoder",VideoDecoderChoice.pick("software",decoders,"c2.qti.hevc.decoder"))
  assertEquals("c2.qti.hevc.decoder",VideoDecoderChoice.pick("hardware",decoders.reversed(),"c2.android.hevc.decoder"))
 }
 @Test fun noDecoderOfTheChosenKindKeepsThePlatformPick(){
  assertEquals("c2.qti.av1.decoder",VideoDecoderChoice.pick("software",listOf("c2.qti.av1.decoder" to false),"c2.qti.av1.decoder"))
  assertNull(VideoDecoderChoice.pick("hardware",emptyList(),null))
 }
 @Test fun platformSoftwareNamesBeforeApi29(){
  assertTrue(VideoDecoderChoice.isSoftwareName("OMX.google.h264.decoder"))
  assertTrue(VideoDecoderChoice.isSoftwareName("c2.android.av1.decoder"))
  assertFalse(VideoDecoderChoice.isSoftwareName("OMX.qcom.video.decoder.avc"))
 }
}
