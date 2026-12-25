package app.mygs.receiver

/** Decoder choices the play screens set from Settings > Streaming before a stream starts. */
object DecoderOptions {
 /** Decoder operating rate: asks the decoder to run as fast as it can (KEY_OPERATING_RATE). */
 @Volatile var operatingRate=false
}

/** Low-latency decoder settings and the newest-frame output rule. The key names are the SoC
 * vendors' own; setting them, and showing only the newest decoded frame, are techniques known
 * from Moonlight Android's decoder setup and render loop; written independently. */
internal object DecoderTuning {
 class Keys(val label:String,val values:Map<String,Int>)
 class Output(val index:Int,val ptsUs:Long,val readyNs:Long)

 /** Format keys that stop a hardware decoder holding frames back, chosen by decoder name. */
 fun vendorKeys(decoder:String):Keys {
  val name=decoder.lowercase()
  fun family(vararg prefixes:String)=prefixes.any{name.startsWith(it)}
  val (tag,keys)=when{
   family("c2.qti","omx.qcom")->"qti" to mapOf("vendor.qti-ext-dec-low-latency.enable" to 1,"vendor.qti-ext-dec-picture-order.enable" to 1)
   family("c2.hisi","omx.hisi")->"hisi" to mapOf("vendor.hisi-ext-low-latency-video-dec.video-scene-for-low-latency-req" to 1,"vendor.hisi-ext-low-latency-video-dec.video-scene-for-low-latency-rdy" to -1)
   family("c2.exynos","omx.exynos")->"exynos" to mapOf("vendor.rtc-ext-dec-low-latency.enable" to 1)
   family("c2.amlogic","omx.amlogic")->"amlogic" to mapOf("vendor.low-latency.enable" to 1)
   else->null to emptyMap()
  }
  // MediaTek, MStar and Fire TV builds read this plain key in their own codec glue, whatever
  // the decoder is called; a stock framework ignores it.
  return Keys(listOfNotNull("vdec",tag).joinToString("+"),keys+("vdec-lowlatency" to 1))
 }

 /** What one decoder needs beyond its vendor keys: no adaptive playback (no maximum size keys),
  * skipped when another decoder can play the stream, and the H.264 SPS fix-up in the native
  * receiver (one reference frame, Constrained High), [DecoderKeepAwake] while a stream plays, and
  * KEY_OPERATING_RATE (off for every decoder until a measurement favours it). */
 data class Quirks(val noAdaptivePlayback:Boolean=false,val knownBad:Boolean=false,val spsPatch:Boolean=false,val keepAwake:Boolean=false,val operatingRate:Boolean=false)

 /** Read when a decoder is configured: `adb shell setprop debug.mygs.operating_rate 1` (or 0) overrides the rest for a measurement. */
 const val OPERATING_RATE_PROPERTY="debug.mygs.operating_rate"
 /** Whether KEY_OPERATING_RATE is set: [property] "1" or "0" wins, else the decoder's quirk or the Settings choice. */
 fun operatingRate(quirks:Quirks,setting:Boolean,property:String?)=when(property?.trim()){"1"->true;"0"->false;else->quirks.operatingRate||setting}

 /** Decoder name prefixes (lower case) and their quirks; the first match wins. Only the
  * MediaTek entry is measured and keeps today's behaviour. The Qualcomm,
  * Amlogic, Exynos and Realtek entries come from public reports and are untested here. */
 private val QUIRKS=listOf(
  listOf("c2.mtk","omx.mtk") to Quirks(),
  // The next four and the last are untested, from public reports of other streaming clients.
  listOf("c2.qti","omx.qcom") to Quirks(spsPatch=true),
  listOf("c2.amlogic","omx.amlogic") to Quirks(noAdaptivePlayback=true),
  // Keep awake measured on a Galaxy S24 FE (Exynos 2400e), 27 November 2026: decode about 15 to 9 ms at 60 fps, no 60 ms frame each second.
  listOf("c2.exynos","omx.exynos","omx.sec") to Quirks(spsPatch=true,keepAwake=true),
  listOf("c2.realtek","omx.realtek") to Quirks(noAdaptivePlayback=true,spsPatch=true),
  // Untested: a software FFmpeg wrapper some TV builds list ahead of their hardware decoder.
  listOf("omx.ffmpeg") to Quirks(knownBad=true),
 )

 fun quirks(decoder:String):Quirks {
  val name=decoder.lowercase()
  return QUIRKS.firstOrNull{(prefixes,_)->prefixes.any{name.startsWith(it)}}?.second?:Quirks()
 }

 /** Takes every output that is ready, shows only the newest and drops the rest, so a burst or
  * a source running faster than the screen never becomes standing delay. Returns the drops. */
 inline fun presentNewest(next:()->Output?,drop:(Output)->Unit,show:(Output)->Unit):Int {
  var held=next()?:return 0
  var dropped=0
  while(true){val newer=next()?:break;drop(held);dropped++;held=newer}
  show(held);return dropped
 }
}
