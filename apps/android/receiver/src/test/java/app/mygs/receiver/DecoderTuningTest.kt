package app.mygs.receiver

import org.junit.Assert.*
import org.junit.Test

class DecoderTuningTest {
 private fun run(ready:List<Int>):Triple<Int,List<Int>,List<Int>> {
  val queue=ArrayDeque(ready);val dropped=mutableListOf<Int>();val shown=mutableListOf<Int>()
  val count=DecoderTuning.presentNewest({queue.removeFirstOrNull()?.let{DecoderTuning.Output(it,it*10L,0)}},{dropped.add(it.index)},{shown.add(it.index)})
  return Triple(count,dropped,shown)
 }
 @Test fun onlyTheNewestReadyFrameIsShownAndOlderOnesAreReleasedUnshown(){
  assertEquals(Triple(0,emptyList<Int>(),emptyList<Int>()),run(emptyList()))
  assertEquals(Triple(0,emptyList<Int>(),listOf(4)),run(listOf(4)))
  assertEquals(Triple(2,listOf(4,5),listOf(6)),run(listOf(4,5,6)))
 }
 @Test fun everyDecoderGetsTheMediaTekKeyAndKnownFamiliesTheirOwn(){
  val mstar=DecoderTuning.vendorKeys("OMX.MS.HEVC.Decoder")
  assertEquals("vdec",mstar.label);assertEquals(mapOf("vdec-lowlatency" to 1),mstar.values)
  val qti=DecoderTuning.vendorKeys("c2.qti.hevc.decoder")
  assertEquals("vdec+qti",qti.label)
  assertEquals(1,qti.values["vendor.qti-ext-dec-low-latency.enable"]);assertEquals(1,qti.values["vendor.qti-ext-dec-picture-order.enable"])
  assertEquals(DecoderTuning.vendorKeys("OMX.qcom.video.decoder.avc").values,qti.values)
  assertEquals(-1,DecoderTuning.vendorKeys("OMX.hisi.video.decoder.hevc").values["vendor.hisi-ext-low-latency-video-dec.video-scene-for-low-latency-rdy"])
  assertEquals(1,DecoderTuning.vendorKeys("OMX.Exynos.avc.dec").values["vendor.rtc-ext-dec-low-latency.enable"])
  assertEquals(1,DecoderTuning.vendorKeys("OMX.amlogic.hevc.decoder.awesome").values["vendor.low-latency.enable"])
  assertEquals(1,DecoderTuning.vendorKeys("c2.android.avc.decoder").values.size)
 }
 @Test fun quirksAreLookedUpByDecoderNameAndMediaTekKeepsTodaysBehaviour(){
  val none=DecoderTuning.Quirks()
  assertEquals(none,DecoderTuning.quirks("c2.mtk.avc.decoder"))
  assertEquals(none,DecoderTuning.quirks("OMX.MTK.VIDEO.DECODER.HEVC"))
  assertEquals(none,DecoderTuning.quirks("c2.android.avc.decoder"))
  assertTrue(DecoderTuning.quirks("c2.qti.avc.decoder").spsPatch)
  assertTrue(DecoderTuning.quirks("OMX.qcom.video.decoder.avc").spsPatch)
  assertTrue(DecoderTuning.quirks("OMX.amlogic.avc.decoder.awesome2").noAdaptivePlayback)
  assertTrue(DecoderTuning.quirks("c2.exynos.h264.decoder").spsPatch)
  // Only Exynos keeps its video block awake while a stream plays.
  assertTrue(DecoderTuning.quirks("c2.exynos.hevc.decoder").keepAwake)
  assertFalse(DecoderTuning.quirks("c2.qti.hevc.decoder").keepAwake||DecoderTuning.quirks("c2.mtk.hevc.decoder").keepAwake)
  assertEquals(DecoderTuning.Quirks(noAdaptivePlayback=true,spsPatch=true),DecoderTuning.quirks("OMX.realtek.video.decoder"))
  assertTrue(DecoderTuning.quirks("OMX.ffmpeg.h264.decoder").knownBad)
 }
 @Test fun operatingRateIsOffForEveryDecoderUnlessTheSettingOrTheDebugPropertyTurnsItOn(){
  for(name in listOf("OMX.MS.HEVC.Decoder","c2.mtk.hevc.decoder","c2.exynos.hevc.decoder","c2.qti.avc.decoder","OMX.amlogic.hevc.decoder","c2.android.avc.decoder"))
   assertFalse(name,DecoderTuning.quirks(name).operatingRate)
  val none=DecoderTuning.Quirks();val on=DecoderTuning.Quirks(operatingRate=true)
  assertFalse(DecoderTuning.operatingRate(none,false,null))
  assertFalse(DecoderTuning.operatingRate(none,false,""))
  assertTrue(DecoderTuning.operatingRate(none,true,null))
  assertTrue(DecoderTuning.operatingRate(on,false,null))
  // `setprop debug.mygs.operating_rate 1` or 0 decides for a measurement, whatever the quirk and setting say.
  assertTrue(DecoderTuning.operatingRate(none,false,"1"))
  assertFalse(DecoderTuning.operatingRate(on,true,"0"))
  assertEquals("debug.mygs.operating_rate",DecoderTuning.OPERATING_RATE_PROPERTY)
 }
}
