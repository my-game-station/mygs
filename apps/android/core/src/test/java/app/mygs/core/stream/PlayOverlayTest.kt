package app.mygs.core.stream

import app.mygs.receiver.ReceiverTelemetry
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import app.mygs.core.panel.*
import app.mygs.core.settings.*

class PlayOverlayTest {
 private fun telemetry(frames:Long,dropped:Long=0,gaps:Long=0,bits:Long?=null,decode:Long?=null,present:Long?=null)=
  ReceiverTelemetry(frames,dropped,bits,0,0,gaps,0,0,null,decodeUs=decode,receiveToPresentUs=present)

 @Test fun a_sample_is_the_change_since_the_last_reading(){
  val first=perfSample(null,telemetry(100,dropped=3),0)
  assertNull(first.fps);assertEquals(0L,first.dropped);assertEquals(3L,first.droppedTotal)
  val next=perfSample(telemetry(100,dropped=3,gaps=1),telemetry(160,dropped=5,gaps=2,bits=24_500_000,decode=4200,present=11_400),1000)
  assertEquals(PerfSample(60,24.5,4.2,11.4,2,1,5,2),next)
  // A late tick does not inflate the rate, and a counter that started again is not a negative one.
  assertEquals(58,perfSample(telemetry(0),telemetry(59),1010).fps)
  assertEquals(0,perfSample(telemetry(500),telemetry(20),1000).fps)
 }

 @Test fun capture_encode_and_round_trip_show_only_when_reported(){
  val sample=PerfSample(captureMs=2.5,hostMs=4.2,rttMs=12.0)
  assertTrue(perfItems(null,PerfSample(),null).isEmpty())
  assertEquals(listOf("CAPTURE" to "2.5 ms","ENCODE" to "4.2 ms","RTT" to "12 ms"),
   perfItems(null,sample,null).map{it.label to it.value})
  fun latencyRows(s:PerfSample)=streamFigures(null,s,null).filter{it.kind==Kind.TIME}.map{it.label to it.value}
  assertTrue(latencyRows(PerfSample()).isEmpty())
  assertEquals(listOf("Capture" to "2.5 ms","Encode" to "4.2 ms","Network round trip" to "12 ms"),latencyRows(sample))
 }

 @Test fun a_blocked_udp_port_shows_one_stats_row_only_when_reported(){
  assertTrue(streamFigures(null,PerfSample(),null).none{it.label=="Media path"})
  val row=streamFigures(null,PerfSample(udpBlocked=true),null).single{it.label=="Media path"}
  assertEquals(PerfItem(Kind.NET,"Media path",UDP_BLOCKED_TEXT,Level.WARN),row)
  // Not on the bar shown during play.
  assertTrue(perfItems(null,PerfSample(udpBlocked=true),null).isEmpty())
 }

 @Test fun a_reading_long_after_the_last_starts_over(){
  // Sampling paused while neither the bar nor the overlay showed: minutes of drops are not this second's.
  val late=perfSample(telemetry(100,dropped=3),telemetry(18_100,dropped=40),300_000)
  assertNull(late.fps);assertEquals(0L,late.dropped);assertEquals(40L,late.droppedTotal)
 }

 private val host=HostStats(cpuPct=23.4,cpuTemp=54.0,gpuPct=80.0,gpuTemp=67.4,ramUsedMb=12_595,ramTotalMb=32_768)

 @Test fun the_one_percent_low_shows_once_measured(){
  val facts=StreamFacts("h264",1920,1080,60,false,null)
  assertTrue(perfItems(facts,PerfSample(60),null).none{it.label=="1% LOW"})
  val s=PerfSample(60,lowFps=41.6,worstFrameMs=38.4)
  assertEquals("42" to Level.WARN,perfItems(facts,s,null).first{it.label=="1% LOW"}.let{it.value to it.level})
  assertEquals("42 fps, worst 38 ms",lowText(s.lowFps,s.worstFrameMs));assertNull(lowText(null,5.0))
  assertEquals(41.6,perfSample(null,ReceiverTelemetry(0,0,null,0,0,0,0,0,null,lowFps=41.6),0).lowFps)
 }

 @Test fun a_bad_value_is_marked(){
  val facts=StreamFacts("h264",1920,1080,60,false,null)
  fun level(fps:Int)=perfItems(facts,PerfSample(fps),null).single().level
  assertEquals(Level.OK,level(58));assertEquals(Level.WARN,level(45));assertEquals(Level.BAD,level(25))
  assertEquals(Level.WARN,perfItems(null,null,HostStats(gpuPct=99.0,gpuTemp=83.0)).single().level)
  assertEquals(Level.BAD,perfItems(null,null,HostStats(cpuTemp=94.0)).single().level)
  assertEquals(Level.WARN,perfItems(null,null,HostStats(ramUsedMb=30_000,ramTotalMb=32_768)).single().level)
  assertEquals(Level.WARN,perfItems(null,PerfSample(presentMs=45.0),null).single().level)
  // Drops and gaps show only when there are some, marked as trouble.
  assertEquals(listOf(PerfItem(Kind.LOSS,"DROPPED","3",Level.WARN),PerfItem(Kind.LOSS,"GAPS","1",Level.WARN)),perfItems(null,PerfSample(dropped=3,gaps=1),null))
  assertTrue(perfItems(null,PerfSample(dropped=0,gaps=0),null).isEmpty())
 }

 @Test fun host_figures_are_read_from_the_metrics_reply(){
  val reply=JSONObject("""{"ts":1,"cpu":{"name":"Ryzen 9","usage_pct":12.5,"temp_c":61},"ram":{"used_mb":8192,"total_mb":32768},
   "gpu":{"name":"RTX 3090","usage_pct":97,"temp_c":71,"vram_used_mb":6144,"vram_total_mb":24576},"game":{"title_id":"x","name":"y","running":true,"fps":{"current":59.6,"avg":59,"min":55,"max":60,"window_s":10}}}""")
  assertEquals(HostStats(12.5,61.0,"Ryzen 9",97.0,71.0,"RTX 3090",6144,24576,8192,32768,59.6),hostStats(reply))
  // A host that reports nothing it cannot read: every figure is absent, none is zero.
  assertEquals(HostStats(),hostStats(JSONObject("""{"ts":1,"gpu":{}}""")))
 }

 @Test fun the_stats_tab_shows_the_stream_two_by_two_and_leaves_out_what_is_not_measured(){
  val facts=StreamFacts("av1",2560,1440,120,true,null)
  assertEquals("2560×1440 · 120 fps · AV1 · HDR",picture(facts))
  assertTrue(streamFigures(facts,null,null).isEmpty())
  val figures=streamFigures(facts,PerfSample(118,80.0,3.0,12.6,1,0,7,2),HostStats(gameFps=119.6))
  assertEquals(listOf("Frame rate" to "118 fps","Game on host" to "120 fps","Bitrate" to "80.0 Mbps","Decode" to "3.0 ms","Receive to present" to "13 ms","Dropped frames" to "7","Stream gaps" to "2"),
   figures.map{it.label to it.value})
  // Totals since the stream began; marked only while they still grow.
  assertEquals(listOf(Level.WARN,Level.OK),figures.takeLast(2).map{it.level})
  val software=streamFigures(facts,PerfSample(decoder="c2.android.avc.decoder",decoderSoftware=true),null).first{it.label=="Decoder"}
  assertEquals("c2.android.avc.decoder (software)" to Level.WARN,software.value to software.level)
 }

 @Test fun the_info_facts_are_one_line_each_and_leave_out_what_is_not_known(){
  assertTrue(infoFacts("",null,null,null,null,null,null,null,emptyList()).isEmpty())
  val facts=StreamFacts("hevc",3840,2160,60,true,null)
  val all=infoFacts("Den","Wi-Fi","UDP",facts,PerfSample(60,48.0,3.0,12.0,droppedTotal=2,gapsTotal=1,hostMs=4.0,rttMs=2.0),host,3,65*60_000L,listOf(80,15))
  assertEquals(listOf("Host" to "Den","Link" to "Wi-Fi · UDP","Picture" to "3840×2160 · 60 fps · HEVC · HDR","Frame rate" to "60 fps","Bitrate" to "48.0 Mbps",
   "Encode" to "4.0 ms","Network round trip" to "2.0 ms","Decode" to "3.0 ms","Receive to present" to "12 ms","Dropped frames" to "2","Stream gaps" to "1",
   "Freezes" to "3","Play time" to "1 h 5 min","Controller 1 battery" to "80%","Controller 2 battery" to "15%","Host CPU" to "23% 54°C","Host GPU" to "80% 67°C","Host RAM" to "12.3/32 GB"),
   all.map{it.label to it.value})
  assertEquals(Level.WARN,all.first{it.label=="Controller 2 battery"}.level)
  assertEquals("12 min",playTime(12*60_000L+59_000));assertEquals(listOf("Controller battery"),infoFacts("",null,null,null,null,null,null,null,listOf(50)).map{it.label})
  // A player with no stream has none.
  assertTrue(TestPlayer().info().isEmpty())
 }

 private fun applied(body:String)=JSONObject("""{"mygs_action":"session.settings.apply",$body}""")

 @Test fun liveRowsSendOneCommandAndStoreOnlyTheAcknowledgedValue(){
  val prefs=FakePrefs()
  val settings=ClientSettings(prefs)
  val state=LiveOverlaySettings(42).also{it.save=settings::saveLive}
  val sent=mutableListOf<JSONObject>()
  val values=JSONObject("""{"display.resolution":"1920x1080","display.fps":60,"speed":2}""")
  val attach=StreamSetup.attach(settings)
  state.seedPicture(StreamFacts("h264",3840,2160,120,false,null))
  fun edit()=state.request(values){sent.add(JSONObject(it))}
  assertTrue(edit())
  assertFalse(edit())
  assertTrue(state.pending())
  assertEquals(1,sent.size)
  assertEquals("session.settings.apply",sent.single().getString("type"))
  assertEquals("1920x1080",sent.single().getJSONObject("values").getString("display.resolution"))
  assertEquals(emptyMap<String,Any?>(),prefs.map)
  assertEquals("3840x2160",state.confirmed["display.resolution"])
  val confirmed=state.receive(42,applied("""
   "ok":false,"error":{"code":"live-refused","layer":"game","message":"A level is loading"},
   "settings":{"applied":{"display.resolution":"1600x900"},"values":{"speed":2},
   "refused":{"display.fps":"A level is loading"}}
  """))
  assertEquals(mapOf("display.resolution" to "1600x900","speed" to 2L),confirmed)
  assertEquals(mapOf("resolution" to "1600x900"),prefs.map)
  assertEquals(120,state.confirmed["display.fps"])
  assertEquals("live-refused",state.failureFor("display.fps")?.code)
  assertEquals("game",state.failureFor("display.fps")?.layer)
  assertEquals("A level is loading",state.failureFor("display.fps")?.reason)
  assertFalse(state.pending())
  assertFalse(StreamSetup.needsReattach(attach,StreamSetup.attach(settings),false,state.pending()))
  assertTrue(edit())
  assertFalse(StreamSetup.needsReattach(attach,JSONObject(attach.toString()).put("fec",false),false,state.pending()))
  for((code,layer) in listOf("live-timeout" to "game","action-failed" to "encoder","live-refused" to "encoder")){
   val uncommitted=applied("""
    "ok":false,"error":{"code":"$code","layer":"$layer"},
    "settings":{"applied":{"display.resolution":"1280x720"},"values":{},"refused":{}}
   """)
   state.receive(42,uncommitted)
   assertEquals("1600x900",prefs.map["resolution"])
   assertFalse(state.pending())
   assertTrue(edit())
  }
 }

 @Test fun liveRowsIgnoreRepliesFromAnOldSessionAndReadBackTheSavedMode(){
  val prefs=FakePrefs()
  val settings=ClientSettings(prefs)
  settings.changeResolution(1080)
  val state=LiveOverlaySettings(42).also{it.save=settings::saveLive}
  assertTrue(state.begin(JSONObject("""{"display.resolution":"1600x900","display.fps":50}""")))
  val reply=applied(""" "ok":true,"settings":{"applied":{"display.resolution":"1600x900","display.fps":50}} """)
  state.receive(41,reply)
  assertEquals(mapOf("resolution" to 1080),prefs.map)
  assertTrue(state.pending())
  state.receive(42,reply)
  val reopened=ClientSettings(prefs)
  var next:Triple<Int,Int,Int>?=null
  StreamSetup.savedPicture(reopened,null){_,size,fps->
   next=Triple(size!!.first,size.second,fps!!)
   null
  }
  assertEquals(Triple(1600,900,50),next)
  assertEquals(50,reopened.fps)
  reopened.changeResolution(720)
  assertEquals(720,ClientSettings(prefs).resolution)
  assertNull(ClientSettings(prefs).exactResolution)
 }

 private fun launchPicture()=JSONObject("""{"current":[1920,1080],"supported":[[1920,1080,60],[1280,720,60]],"max_fps":60}""")
 private fun streamFormat(width:Int,height:Int,fps:Int)=JSONObject().put("ok",true).put("width",width).put("height",height).put("fps",fps)

 @Test fun liveRowsKeepDecoderLimitsWhenReattachingAndResumingAfterASmallerFormat(){
  val initial=launchPicture()
  val display=StreamSetup.SessionDisplay(initial)
  display.facts=StreamFacts("h264",1920,1080,60,false,null)
  display.finishFormat(streamFormat(1280,720,30))
  assertEquals(StreamFacts("h264",1280,720,30,false,null),display.facts)
  val liveAttach=display.request
  assertTrue(StreamSetup.sameAttach(initial,liveAttach))
  display.request=StreamSetup.forResume(liveAttach,JSONObject().put("bitrate_kbps",30_000))
  display.request=StreamSetup.forResume(display.request,JSONObject().put("fec",true))
  assertEquals("[1920,1080]",display.request.getJSONArray("current").toString())
  assertEquals("[[1920,1080,60],[1280,720,60]]",display.request.getJSONArray("supported").toString())
  assertEquals(60,display.request.getInt("max_fps"))
  assertEquals(Triple(1920,1080,60),display.decoderLimits)
 }

 @Test fun liveSizesGoUpToWhatTheDeviceDecodesNotTheStartSize(){
  // A 4K-capable TV showing 1080p: the stream starts at 1080p, live sizes reach 4K.
  val tv=StreamSetup.SessionDisplay(JSONObject("""{"current":[1920,1080],"supported":[[1920,1080,60],[3840,2160,60],[2560,1440,120],[1280,720,120]],"max_fps":60}"""))
  assertEquals(Triple(3840,2160,60),tv.decoderLimits)
  // A device that decodes only up to 1080p stops there.
  val small=StreamSetup.SessionDisplay(JSONObject("""{"current":[1920,1080],"supported":[[1920,1080,60],[1280,720,60]]}"""))
  assertEquals(Triple(1920,1080,60),small.decoderLimits)
 }

 @Test fun liveRowsCanEditAndReconnectAfterARefusedOrMissingFormat(){
  val current=StreamFacts("h264",1280,720,30,false,null)
  for (format in listOf(null,JSONObject().put("ok",false))) {
   val display=StreamSetup.SessionDisplay(launchPicture())
   display.facts=current
   val applied=mapOf("display.resolution" to "1920x1080","display.fps" to 60)
   assertTrue(display.expectFormat(applied))
   val wanted=JSONObject().put("audio_codec","raw_pcm")
   fun needsReattach()=StreamSetup.needsReattach(display.request,StreamSetup.forResume(display.request,wanted),false,display.awaitingFormat)
   assertTrue(display.awaitingFormat)
   assertFalse(needsReattach())
   display.finishFormat(format)
   assertFalse(display.awaitingFormat)
   assertTrue(needsReattach())
   assertEquals(current,display.facts)
   assertTrue(display.expectFormat(applied))
   display.finishFormat(streamFormat(1920,1080,60))
   assertFalse(display.awaitingFormat)
   assertFalse(display.expectFormat(applied))
   assertTrue(needsReattach())
  }
 }

 @Test fun a_reconnect_changes_the_bitrate_and_nothing_else(){
  val display=JSONObject("""{"current":[3840,2160],"supported":[[3840,2160,60]],"codecs":["hevc","h264"],"hdr":true,"hdr_codecs":["hevc"],
   "preferred_codec":"hevc","bitrate_kbps":null,"adaptive_bitrate":true,"max_fps":60,"max_height":null}""")
  assertEquals(0,StreamSetup.bitrateMbps(display))
  val fixed=StreamSetup.withBitrate(display,50)
  assertEquals(50,StreamSetup.bitrateMbps(fixed));assertEquals(50_000,fixed.getInt("bitrate_kbps"));assertFalse(fixed.getBoolean("adaptive_bitrate"))
  // The session's own display is untouched, and going back to Automatic restores it exactly.
  assertTrue(display.isNull("bitrate_kbps"))
  val automatic=StreamSetup.withBitrate(fixed,0)
  assertTrue(automatic.isNull("bitrate_kbps")&&automatic.getBoolean("adaptive_bitrate"))
  for(key in listOf("current","supported","codecs","hdr","hdr_codecs","preferred_codec","max_fps","max_height"))
   assertEquals(key,display.get(key).toString(),fixed.get(key).toString())
  assertEquals(display.length(),fixed.length())
 }

 /** Bitrate, audio codec and error correction are what an attach decides: a change to any one reconnects, Settings as they are do not. */
 @Test fun the_overlay_reconnects_for_a_bitrate_audio_codec_or_error_correction_change(){
  val display=JSONObject("""{"current":[1920,1080],"codecs":["h264"],"hdr":false,"bitrate_kbps":null,"adaptive_bitrate":true,"audio_codec":"opus","fec":true,"fec_adaptive":true}""")
  assertTrue(StreamSetup.sameAttach(display,StreamSetup.forResume(display,StreamSetup.attach(ClientSettings(FakePrefs())))))
  for(change in listOf<(ClientSettings)->Unit>({it.changeBitrateMbps(30)},{it.changeAudioCodec("pcm")},{it.changeFec("off")})){
   val next=StreamSetup.forResume(display,StreamSetup.attach(ClientSettings(FakePrefs()).also(change)))
   assertFalse(StreamSetup.sameAttach(display,next))
   assertEquals(display.getJSONArray("current").toString(),next.getJSONArray("current").toString())
  }
  val next=StreamSetup.forResume(display,StreamSetup.attach(ClientSettings(FakePrefs()).also{it.changeBitrateMbps(30);it.changeAudioCodec("pcm");it.changeFec("off")}))
  assertEquals(30_000,next.getInt("bitrate_kbps"));assertEquals("raw_pcm",next.getString("audio_codec"));assertFalse(next.getBoolean("fec"))
 }
}
