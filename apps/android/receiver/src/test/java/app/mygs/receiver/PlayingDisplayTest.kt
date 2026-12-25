package app.mygs.receiver
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
class PlayingDisplayTest {
 private fun decoder(codec:String,maxHeight:Int,maxFps:Int,hdr10:Boolean=false,hardware:Boolean=true)=
  DecoderFacts(codec,hardware,hdr10){w,h,fps->minOf(w,h)<=maxHeight&&fps<=maxFps}
 private val tv=listOf(decoder("h264",1080,60),decoder("hevc",2160,60,hdr10=true),decoder("av1",2160,60))
 private val uhd=3840 to 2160
 private fun list(json:JSONObject,key:String)=json.getJSONArray(key).let{a->(0 until a.length()).map{a.get(it)}}
 private fun modes(json:JSONObject)=json.getJSONArray("supported").let{a->(0 until a.length()).map{i->a.getJSONArray(i).let{m->listOf(m.getInt(0),m.getInt(1),m.getInt(2))}}}

 /** A phone reports its screen upright and may be held upright at the start: the game's picture lies all the same. */
 @Test fun aScreenIsAsWideAsItsLongSide(){assertEquals(2400 to 1080,PlayingDisplay.lying(1080,2400));assertEquals(2400 to 1080,PlayingDisplay.lying(2400,1080));assertEquals(uhd,PlayingDisplay.lying(3840,2160))}

 @Test fun tvSmoothPreferencesReachTheRequest(){
  val defaults=PlayingDisplay.decide(uhd,emptyList(),tv,true,StreamPreferences())!!
  assertEquals("udp",defaults.getString("video_transport"))
  assertTrue(defaults.getBoolean("fec"))
  assertEquals("request",defaults.getString("loss_recovery"))
  assertEquals(80,defaults.getInt("late_window_ms"))
  assertEquals("single",defaults.getString("frame_cap"))
  assertTrue(defaults.getBoolean("pacing"))
  assertTrue(defaults.getBoolean("early_loss"))
  assertTrue(defaults.getBoolean("audio_fec"))
  assertFalse(PlayingDisplay.decide(uhd,emptyList(),tv,true,StreamPreferences(audioFec=false))!!.getBoolean("audio_fec"))
  assertFalse(PlayingDisplay.decide(uhd,emptyList(),tv,true,StreamPreferences(earlyLoss=false))!!.getBoolean("early_loss"))
  val choices=StreamPreferences(videoTransport="quic",fec=false,lossRecovery="wait",lateWindowMs=20,frameCap="off",pacing=false)
  val request=PlayingDisplay.decide(uhd,emptyList(),tv,true,choices)!!
  assertEquals("quic",request.getString("video_transport"))
  assertFalse(request.getBoolean("fec"))
  assertEquals("wait",request.getString("loss_recovery"))
  assertEquals(20,request.getInt("late_window_ms"))
  assertEquals("off",request.getString("frame_cap"))
  assertFalse(request.getBoolean("pacing"))
 }
 @Test fun theScreenGoesWithTheRequestForResolutionFollow(){
  // The screen itself, not the size asked for: the native side lists it as screen-<W>x<H>.
  assertEquals(listOf(3840,2160),list(PlayingDisplay.decide(uhd,emptyList(),tv,true,StreamPreferences(),preferredSize=1280 to 720)!!,"screen"))
 }
 @Test fun fourFourFourIsADecoderThatListsAFourFourFourFormat(){
  val yuv444=android.media.MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV444Flexible
  val yuv420=android.media.MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible
  assertTrue(PlayingDisplay.chroma444(intArrayOf(yuv420,yuv444)))
  assertFalse(PlayingDisplay.chroma444(intArrayOf(yuv420)))
  assertFalse(PlayingDisplay.chroma444(intArrayOf()))
 }
 @Test fun fourFourFourCodecsAreListedOnlyWhenChosen(){
  val decoders=listOf(decoder("h264",1080,60),DecoderFacts("hevc",true,true,chroma444=true){w,h,fps->minOf(w,h)<=2160&&fps<=60})
  assertFalse(PlayingDisplay.decide(uhd,emptyList(),decoders,true,StreamPreferences())!!.has("chroma_444"))
  assertEquals(listOf("hevc"),list(PlayingDisplay.decide(uhd,emptyList(),decoders,true,StreamPreferences(chroma444=true))!!,"chroma_444"))
  assertFalse(PlayingDisplay.decide(uhd,emptyList(),tv,true,StreamPreferences(chroma444=true))!!.has("chroma_444"))
 }
 @Test fun audioAndPacketSizeChoicesReachTheRequest(){
  val defaults=PlayingDisplay.decide(uhd,emptyList(),tv,true,StreamPreferences())!!
  assertEquals(listOf(true,5),listOf(defaults.getBoolean("audio"),defaults.getInt("audio_frame_ms")));assertFalse(defaults.has("packet_size"))
  val chosen=PlayingDisplay.decide(uhd,emptyList(),tv,true,StreamPreferences(audio=false,audioFrameMs=10,packetSize="1000"))!!
  assertEquals(listOf(false,10,"1000"),listOf(chosen.getBoolean("audio"),chosen.getInt("audio_frame_ms"),chosen.getString("packet_size")))
 }
 @Test fun theMaximumBitrateReachesTheRequestOnlyWhenChosen(){
  assertFalse(PlayingDisplay.decide(uhd,emptyList(),tv,true,StreamPreferences())!!.has("max_bitrate_mbps"))
  assertEquals(50,PlayingDisplay.decide(uhd,emptyList(),tv,true,StreamPreferences(maxBitrateMbps=50))!!.getInt("max_bitrate_mbps"))
  assertThrows(IllegalArgumentException::class.java){StreamPreferences(maxBitrateMbps=0)}
 }
 @Test fun driftGuardAsksForATenthOfAHertzLessOnlyAtTheScreenRate(){
  assertEquals(59_900,PlayingDisplay.driftGuardMillis(60,60f))
  assertEquals(59_900,PlayingDisplay.driftGuardMillis(60,60.0001f))
  assertNull(PlayingDisplay.driftGuardMillis(60,120f))
  assertNull(PlayingDisplay.driftGuardMillis(60,59.94f))
  fun ask(p:StreamPreferences,hz:Float?)=PlayingDisplay.decide(uhd,emptyList(),tv,true,p,refreshHz=hz)!!
  assertEquals(59_900,ask(StreamPreferences(maxFps=60,driftGuard=true),60f).getInt("fps_millis"))
  // Off, no host support (the preference stays false), another refresh or an unknown one: today's request.
  assertFalse(ask(StreamPreferences(maxFps=60),60f).has("fps_millis"))
  assertFalse(ask(StreamPreferences(maxFps=60,driftGuard=true),120f).has("fps_millis"))
  assertFalse(ask(StreamPreferences(maxFps=60,driftGuard=true),null).has("fps_millis"))
  assertEquals(ask(StreamPreferences(maxFps=60),60f).toString(),ask(StreamPreferences(maxFps=60),null).toString())
 }
 @Test fun tenBitSdrAndFullRangeAreAskedOnlyWhenOnAndAReplyCarriesThem(){
  fun ask(p:StreamPreferences)=PlayingDisplay.decide(uhd,emptyList(),tv,false,p)!!
  assertFalse(ask(StreamPreferences()).has("ten_bit_sdr"));assertFalse(ask(StreamPreferences()).has("full_range"))
  val on=ask(StreamPreferences(tenBitSdr=true,fullRange=true))
  assertTrue(on.getBoolean("ten_bit_sdr"));assertTrue(on.getBoolean("full_range"))
  val plain=VideoStream.fromReply(JSONObject("""{"codec":"hevc","width":1920,"height":1080,"fps":60,"hdr":false}"""))
  assertFalse(plain.tenBit);assertFalse(plain.fullRange)
  val ten=VideoStream.fromReply(JSONObject("""{"codec":"hevc","width":1920,"height":1080,"fps":60,"hdr":false,"ten_bit":true,"full_range":true}"""))
  assertTrue(ten.tenBit);assertTrue(ten.fullRange)
 }
 @Test fun aFractionalScreenRateIsSentAsMillisOnlyAtTheRateItRoundsUpTo(){
  assertEquals(59_940,PlayingDisplay.fractionalMillis(60,59.94f))
  assertEquals(119_880,PlayingDisplay.fractionalMillis(120,119.88f))
  assertNull(PlayingDisplay.fractionalMillis(30,59.94f))
  assertNull(PlayingDisplay.fractionalMillis(60,60f))
  assertNull(PlayingDisplay.fractionalMillis(60,59.999f))
  fun ask(hz:Float?)=PlayingDisplay.decide(uhd,emptyList(),tv,true,StreamPreferences(maxFps=60),refreshHz=hz)!!
  assertEquals(59_940,ask(59.94f).getInt("fps_millis"))
  assertFalse(ask(60f).has("fps_millis"))
 }
 @Test fun softwareH264IsTheFallbackAtACappedModeAndOnlyWithoutHardware(){
  val software=listOf(decoder("h264",2160,120,hardware=false),decoder("hevc",2160,120,hardware=false))
  val request=PlayingDisplay.decide(uhd,emptyList(),software,false,StreamPreferences())!!
  assertEquals(listOf("h264"),list(request,"codecs"))
  assertTrue(modes(request).all{(w,h,fps)->w.toLong()*h<=1280L*720&&fps<=60})
  assertEquals(listOf(1280,720,60),modes(request).maxByOrNull{it[0]*it[1]})
  val withHardware=PlayingDisplay.decide(uhd,emptyList(),software+decoder("h264",1080,60),false,StreamPreferences())!!
  assertTrue(modes(withHardware).any{(w,h,_)->w==1920&&h==1080})
 }
 @Test fun repeatedDecoderCrashesCapTheModeToTheSafeOne(){
  val safe=PlayingDisplay.decide(uhd,emptyList(),tv,true,StreamPreferences(),safe=true)!!
  assertTrue(modes(safe).all{(w,h,fps)->w.toLong()*h<=1920L*1080&&fps<=60})
  assertTrue(modes(PlayingDisplay.decide(uhd,emptyList(),tv,true,StreamPreferences())!!).any{(w,_,_)->w==3840})
 }
 @Test fun theDecoderReportNamesTheBestDecoderPerCodecAndDepth(){
  val soft=DecoderFacts("hevc",false,true,Triple(7680,4320,120)){_,_,_->true}
  val hard=DecoderFacts("hevc",true,true,Triple(3840,2160,60)){_,_,_->true}
  val none=DecoderFacts("av1",true,false){_,_,_->true}
  val report=PlayingDisplay.decoderReport(listOf(soft,hard,none)).let{a->(0 until a.length()).map{a.getJSONObject(it)}}
  assertEquals(2,report.size)
  val sdr=report.first{!it.has("ten_bit")}
  assertEquals(listOf("hevc",3840,2160,60,true),listOf(sdr.getString("codec"),sdr.getInt("max_width"),sdr.getInt("max_height"),sdr.getInt("max_fps"),sdr.getBoolean("hardware")))
  assertTrue(report.any{it.optBoolean("ten_bit")})
  assertTrue(PlayingDisplay.decide(uhd,emptyList(),listOf(hard),true,StreamPreferences())!!.has("decoders"))
 }
 @Test fun aTvsPublishedPanelSizeIsReadStrictly(){
  assertEquals(3840 to 2160,PlayingDisplay.panelSize("3840x2160"))
  assertEquals(null,PlayingDisplay.panelSize(""));assertEquals(null,PlayingDisplay.panelSize("4k"));assertEquals(null,PlayingDisplay.panelSize("3840x2160x60"));assertEquals(null,PlayingDisplay.panelSize("99999x1"))
 }
 @Test fun theAcknowledgedModeIsRecheckedAndBecomesTheNextLaunchTarget(){
  val display=PlayingDisplay.decide(uhd,emptyList(),tv,true,StreamPreferences(maxFps=60),1600 to 900,50)!!
  assertEquals("[1600,900]",display.getJSONArray("current").toString())
  assertEquals(listOf(1600,900,50),modes(display).first())
  assertEquals(50,display.getInt("max_fps"))

  val fallback=PlayingDisplay.decide(uhd,emptyList(),tv,true,StreamPreferences(maxFps=60),7680 to 4320,90)!!
  assertEquals("[3840,2160]",fallback.getJSONArray("current").toString())
  assertEquals(listOf(3840,2160,60),modes(fallback).first())
  assertEquals(60,fallback.getInt("max_fps"))
 }
 @Test fun aUhdHdrTvGetsHevcFirstAndHdr(){
  val result=PlayingDisplay.decide(uhd,emptyList(),tv,true,StreamPreferences())!!
  assertEquals(listOf(3840,2160,60),modes(result).first())
  assertEquals(listOf("hevc","av1"),list(result,"codecs"))
  assertTrue(result.getBoolean("hdr"));assertEquals(listOf("hevc"),list(result,"hdr_codecs"))
  assertTrue(result.isNull("preferred_codec"));assertTrue(result.getBoolean("adaptive_bitrate"))
  assertTrue(result.isNull("bitrate_kbps"));assertTrue(result.isNull("max_fps"));assertTrue(result.isNull("max_height"))
 }
 @Test fun anSdrScreenOrAnHdrOptOutStaysSdr(){
  assertFalse(PlayingDisplay.decide(uhd,emptyList(),tv,false,StreamPreferences())!!.getBoolean("hdr"))
  val off=PlayingDisplay.decide(uhd,emptyList(),tv,true,StreamPreferences(hdr=false))!!
  assertFalse(off.getBoolean("hdr"));assertEquals(0,off.getJSONArray("hdr_codecs").length())
 }
 @Test fun capsChooseA1080pModeWhereH264LeadsAndPreferencesPassThrough(){
  val prefs=StreamPreferences(maxHeight=1080,maxFps=30,bitrateKbps=40000,hdr=false)
  val result=PlayingDisplay.decide(uhd,emptyList(),tv,true,prefs)!!
  assertTrue(modes(result).all{(w,h,fps)->minOf(w,h)<=1080&&fps==30})
  assertEquals(listOf("h264","hevc","av1"),list(result,"codecs"))
  assertEquals(40000,result.getInt("bitrate_kbps"));assertFalse(result.getBoolean("adaptive_bitrate"))
  assertEquals(30,result.getInt("max_fps"));assertEquals(1080,result.getInt("max_height"))
  assertTrue(result.isNull("audio_codec"));assertTrue(result.getBoolean("fec"))
  val inherit=PlayingDisplay.decide(uhd,emptyList(),tv,true,StreamPreferences(fec=null))!!
  assertTrue(inherit.isNull("fec"))
  val sound=PlayingDisplay.decide(uhd,emptyList(),tv,true,StreamPreferences(audioCodec="raw_pcm",fec=true))!!
  assertEquals("raw_pcm",sound.getString("audio_codec"));assertTrue(sound.getBoolean("fec"))
  assertThrows(IllegalArgumentException::class.java){StreamPreferences(audioCodec="flac")}
 }
 @Test fun aChosenCodecLeadsOnlyWhenItDecodes(){
  val av1=PlayingDisplay.decide(1920 to 1080,emptyList(),tv,false,StreamPreferences(codec=StreamPreferences.Codec.AV1))!!
  assertEquals("av1",av1.getString("preferred_codec"));assertEquals("av1",list(av1,"codecs").first())
  val missing=PlayingDisplay.decide(1920 to 1080,emptyList(),listOf(decoder("h264",1080,60)),false,StreamPreferences(codec=StreamPreferences.Codec.HEVC))!!
  assertTrue(missing.isNull("preferred_codec"));assertEquals(listOf("h264"),list(missing,"codecs"))
 }
 @Test fun aChosenCodecNarrowsTheModeToWhatItDecodes(){
  val h264=PlayingDisplay.decide(uhd,emptyList(),tv,true,StreamPreferences(codec=StreamPreferences.Codec.H264))!!
  assertEquals(listOf(1920,1080,60),modes(h264).first{(w,h,_)->w==1920&&h==1080})
  assertTrue(modes(h264).all{(w,h,_)->minOf(w,h)<=1080})
  assertEquals("h264",h264.getString("preferred_codec"));assertEquals("h264",list(h264,"codecs").first())
 }
 @Test fun softwareHevcIsIgnoredButSoftwareH264IsAFallback(){
  val soft=listOf(decoder("h264",1080,30,hardware=false),decoder("hevc",2160,60,hardware=false))
  assertEquals(listOf("h264"),list(PlayingDisplay.decide(1920 to 1080,emptyList(),soft,false,StreamPreferences())!!,"codecs"))
  assertNull(PlayingDisplay.decide(1920 to 1080,emptyList(),emptyList(),false,StreamPreferences()))
 }
 @Test fun supportSummarisesCodecsSizeRateAndWhyHdrIsOff(){
  val support=PlayingDisplay.summarize(uhd,emptyList(),tv,true)
  assertEquals(listOf("h264","hevc","av1"),support.codecs);assertEquals(3840,support.maxWidth);assertEquals(2160,support.maxHeight);assertEquals(60,support.maxFps)
  assertTrue(support.hdr);assertNull(support.hdrUnavailable)
  assertEquals("Screen has no HDR",PlayingDisplay.summarize(uhd,emptyList(),tv,false).hdrUnavailable)
  assertEquals("No HDR decoder",PlayingDisplay.summarize(uhd,emptyList(),listOf(decoder("h264",1080,60)),true).hdrUnavailable)
 }
 @Test fun only_the_phone_path_picks_90(){
  val upTo90=listOf(decoder("h264",1080,90))
  val phone=PlayingDisplay.decide(2400 to 1080,emptyList(),upTo90,false,StreamPreferences(maxFps=90),rates=PlayingDisplay.PHONE_RATES)!!
  assertEquals(90,phone.getInt("max_fps"));assertEquals(listOf(2400,1080,90),modes(phone).first())
  assertEquals(90,PlayingDisplay.summarize(2400 to 1080,emptyList(),upTo90,false,PlayingDisplay.PHONE_RATES).maxFps)
  // The TV's default path never tries 90: under its 120 cap a decoder that stops at 90 plays 60, as before.
  assertEquals(listOf(120,60,30),PlayingDisplay.RATES)
  assertEquals(listOf(1920,1080,60),modes(PlayingDisplay.decide(1920 to 1080,emptyList(),upTo90,false,StreamPreferences(maxFps=120))!!).first())
  assertEquals(60,PlayingDisplay.summarize(1920 to 1080,emptyList(),upTo90,false).maxFps)
 }
 @Test fun a_typed_or_display_refresh_rate_is_asked_for_as_it_is(){
  val upTo120=listOf(decoder("h264",1080,120))
  val tvAt75=PlayingDisplay.decide(1920 to 1080,emptyList(),upTo120,false,StreamPreferences(maxFps=75))!!
  assertEquals(75,tvAt75.getInt("max_fps"));assertEquals(listOf(1920,1080,75),modes(tvAt75).first())
  // A decoder that stops under it plays the listed rate below.
  assertEquals(listOf(1920,1080,60),modes(PlayingDisplay.decide(1920 to 1080,emptyList(),listOf(decoder("h264",1080,60)),false,StreamPreferences(maxFps=75))!!).first())
  // 540p is a size of its own under its cap.
  assertEquals(listOf(960,540,60),modes(PlayingDisplay.decide(1920 to 1080,emptyList(),upTo120,false,StreamPreferences(maxHeight=540,maxFps=60))!!).first())
 }
 @Test fun preferencesAndStreamsAreValidated(){
  assertThrows(IllegalArgumentException::class.java){StreamPreferences(maxHeight=900)}
  assertThrows(IllegalArgumentException::class.java){StreamPreferences(maxFps=241)}
  assertThrows(IllegalArgumentException::class.java){StreamPreferences(bitrateKbps=500)}
  assertThrows(IllegalArgumentException::class.java){VideoStream("vp9",1920,1080,60,false)}
  assertThrows(IllegalArgumentException::class.java){VideoStream("h264",1920,1080,60,true)}
  val hdr=VideoStream.fromReply(JSONObject("""{"codec":"hevc","width":3840,"height":2160,"fps":60,"hdr":true}"""))
  assertEquals("video/hevc",hdr.mime);assertTrue(hdr.hdr)
  assertEquals("video/av01",VideoStream("av1",1920,1080,60,false).mime)
 }
 @Test fun hdrMetadataBecomesTheStaticInfoDescriptor(){
  assertNull(HdrStatic.fromReply(null))
  assertNull(HdrStatic.fromReply(JSONObject("""{"max_cll":1000}""")))
  val meta=HdrStatic.fromReply(JSONObject("""{"primaries":[[35400,14600],[8500,39850],[6550,2300]],"white_point":[15635,16450],"max_luminance":10000000,"min_luminance":50,"max_cll":1000,"max_fall":400}"""))!!
  val bytes=meta.descriptor().let{b->ByteArray(b.remaining()).also{b.get(it)}}
  val words=(0 until 12).map{(bytes[1+2*it].toInt() and 255) or ((bytes[2+2*it].toInt() and 255) shl 8)}
  assertEquals(25,bytes.size);assertEquals(0,bytes[0].toInt())
  assertEquals(listOf(35400,14600,8500,39850,6550,2300,15635,16450,1000,50,1000,400),words)
 }
 @Test fun refresh_mode_fits_the_stream_at_the_same_size(){
  fun m(id:Int,hz:Float,w:Int=1920,h:Int=1080)=ScreenMode(id,w,h,hz)
  fun pick(modes:List<ScreenMode>,current:Int,fps:Int,reduce:Boolean=false)=PlayingDisplay.refreshMode(modes,current,fps,reduce)
  val tv=listOf(m(1,50f),m(2,59.94f),m(3,60f),m(4,120f),m(5,60f,3840,2160))
  // A TV at 50 Hz goes to the exact 60, not the 59.94 neighbour, the 120 multiple or the 4K mode.
  assertEquals(3,pick(tv,1,60))
  // At 59.94 the exact 60 is better; with none, 59.94 fits and stays.
  assertEquals(3,pick(tv,2,60))
  assertNull(pick(listOf(m(1,50f),m(2,59.94f)),2,60))
  assertEquals(2,pick(listOf(m(1,50f),m(2,59.94f)),1,60))
  // Already matching: 60 on 60, 60 on 120 (a whole multiple), 120 on 120.
  assertNull(pick(tv,3,60));assertNull(pick(tv,4,60));assertNull(pick(tv,4,120))
  assertEquals(4,pick(tv,3,120))
  // Never another pixel size: the only 60 Hz mode is 4K.
  assertNull(pick(listOf(m(1,50f),m(5,60f,3840,2160)),1,60))
  assertEquals(5,pick(listOf(m(1,50f),m(5,60f,3840,2160),m(6,50f,3840,2160)),6,60))
  // A 90 Hz phone: up to 120 by default, down to 60 only when reduction is allowed.
  val phone=listOf(m(1,60f),m(2,90f),m(3,120f))
  assertEquals(3,pick(phone,2,60));assertEquals(1,pick(phone,2,60,true))
  assertNull(pick(phone.take(2),2,60));assertEquals(1,pick(phone.take(2),2,60,true))
  // The host streams the screen's own 59.94: that mode stays, where a 60.00 stream would switch to the exact 60.
  assertNull(PlayingDisplay.refreshMode(tv,2,60,false,59_940))
  assertNull(PlayingDisplay.refreshMode(listOf(m(1,60000f/1001),m(2,60f)),1,60,false,59_940))
  // A fraction that is not this mode's, or not this rate's, counts for nothing: drift guard's 59.9, a stale 59.94 at 120.
  assertNull(PlayingDisplay.refreshMode(tv,3,60,false,59_900));assertEquals(3,PlayingDisplay.refreshMode(tv,1,60,false,59_940))
  assertEquals(4,PlayingDisplay.refreshMode(tv,2,120,false,59_940))
  // Nothing fits, or the current mode is unknown.
  assertNull(pick(listOf(m(1,50f),m(2,75f)),1,60));assertNull(pick(tv,9,60));assertNull(pick(tv,1,0))
 }
 @Test fun surroundAndDolbyAreAskedOnlyOfAnOutputThatPlaysThem(){
  val pcm=android.media.AudioFormat.ENCODING_PCM_16BIT;val ac3=android.media.AudioFormat.ENCODING_AC3;val eac3=android.media.AudioFormat.ENCODING_E_AC3
  val stereo=OutputFacts(listOf(2),listOf(pcm));val six=OutputFacts(listOf(2,6),listOf(pcm,ac3));val eight=OutputFacts(listOf(2,6,8),listOf(pcm))
  val arc=OutputFacts(listOf(2),listOf(pcm,ac3,eac3));val oldArc=OutputFacts(listOf(2),listOf(pcm,ac3))
  // Outputs, wanted layout, Dolby chosen: PCM channels asked for and the bitstreams listed.
  val table=listOf(
   Triple(listOf(eight),8,false) to (8 to emptyList<String>()),
   Triple(listOf(eight),6,false) to (6 to emptyList()),
   Triple(listOf(six),8,false) to (6 to emptyList()),
   Triple(listOf(stereo,six),6,false) to (6 to emptyList()),
   // Stereo is the default: nothing is asked whatever the output plays.
   Triple(listOf(eight),2,false) to (null to emptyList()),
   Triple(listOf(stereo),8,false) to (null to emptyList()),
   Triple(emptyList<OutputFacts>(),8,true) to (null to emptyList()),
   // Dolby only where no output plays multichannel PCM and one passes the bitstream through.
   Triple(listOf(arc),2,true) to (null to listOf("ac3","eac3")),
   Triple(listOf(oldArc),8,true) to (null to listOf("ac3")),
   Triple(listOf(arc),8,false) to (null to emptyList()),
   Triple(listOf(stereo),2,true) to (null to emptyList()),
   Triple(listOf(six),2,true) to (null to emptyList()),
   Triple(listOf(six),6,true) to (6 to emptyList()),
  )
  for((given,expected) in table)assertEquals("$given",expected,AudioOutputs.request(given.first,given.second,given.third))
  // The display carries the fields only when something is asked.
  assertEquals("{}",PlayingDisplay.audio(JSONObject(),listOf(eight),StreamPreferences()).toString())
  assertEquals(8,PlayingDisplay.audio(JSONObject(),listOf(eight),StreamPreferences(audioChannels=8)).getInt("audio_channels"))
  val dolby=PlayingDisplay.audio(JSONObject(),listOf(arc),StreamPreferences(dolby=true))
  assertFalse(dolby.has("audio_channels"));assertEquals("""["ac3","eac3"]""",dolby.getJSONArray("audio_passthrough").toString())
  assertThrows(IllegalArgumentException::class.java){StreamPreferences(audioChannels=4)}
 }
}
