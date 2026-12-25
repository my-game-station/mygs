package app.mygs.core.settings

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import app.mygs.receiver.DecodeSupport
import app.mygs.core.stream.StreamSetup
import app.mygs.receiver.HapticMode

class PhonePagesTest {
 private val chromaSupport=DecodeSupport(listOf("h264","hevc"),3840,2160,60,true,null,chroma444=true)

 /** A group ends with its Advanced row; the Advanced page is that group's advanced rows alone, and nothing is drawn twice. */
 @Test fun a_group_with_advanced_rows_ends_with_the_row_that_opens_its_page(){
  val s=ClientSettings(FakePrefs());var shown:String?=null
  val main=withAdvanced(streamingRows(s,null,"TV"),null){shown=it}
  assertEquals(listOf("video","audio","delivery"),main.map{it.id})
  assertEquals("streaming:max_bitrate",main.first().rows.last().key)
  for(g in main.drop(1)){assertEquals(advancedKey(g.id),g.rows.last().key);assertEquals("Advanced",g.rows.last().info.title)}
  (main.first{it.id=="audio"}.rows.last() as RowSpec.Link).open!!()
  assertEquals("audio",shown)
  val page=withAdvanced(streamingRows(s,null,"TV"),"audio"){}
  assertEquals(listOf("Audio · Advanced"),page.map{it.title})
  assertEquals(listOf("streaming:audio","streaming:system_audio_effects","streaming:audio_frame"),page.single().rows.map{it.key})
  // A group without advanced rows gets no Advanced row, and an unknown or gone page falls back to the category.
  assertEquals(pictureRows(s,null,"TV").map{g->g.rows.map{it.key}},withAdvanced(pictureRows(s,null,"TV"),null){}.map{g->g.rows.map{it.key}})
  assertEquals(main.map{it.id},withAdvanced(streamingRows(s,null,"TV"),"video"){}.map{it.id})
 }

 @Test fun phone_frame_rates_follow_the_screen_and_the_decoder(){
  fun rates(max:Int?,hz:List<Float>)=ClientSettings.frameRates(max,hz).map{it.value}
  assertEquals(listOf(30,60),rates(120,listOf(60f)))
  assertEquals(listOf(30,60,90),rates(120,listOf(60f,90f)))
  assertEquals(listOf(30,60,90,120),rates(120,listOf(60f,90f,119.88f)))
  assertEquals(listOf(30,60),rates(60,listOf(120f)))
  assertEquals(listOf(30,60),rates(null,listOf(120f)))
  // Only the screen's own rates: a 60/120 Hz screen has no 90.
  assertEquals(listOf(30,60,120),rates(120,listOf(60f,120f)))
  assertEquals(90,ClientSettings.frameRate(90,120,listOf(90f)))
  // A saved rate above what this phone offers reads as its most; unset follows the screen.
  assertEquals(90,ClientSettings.frameRate(120,120,listOf(60f,90f)));assertEquals(60,ClientSettings.frameRate(120,60,listOf(60f,90f,120f)))
  assertEquals(ClientSettings.DISPLAY_REFRESH,ClientSettings.frameRate(0,120,listOf(60f,90f,120f)));assertEquals(60,ClientSettings.frameRate(90,120,listOf(60f,120f)))
  // Unset streams at the screen's refresh, held to the decoder; the TV (no refresh list) keeps 60.
  assertEquals(120,ClientSettings.streamRate(0,120,listOf(60f,120f),120f))
  assertEquals(60,ClientSettings.streamRate(0,120,listOf(60f,120f),60f))
  assertEquals(90,ClientSettings.streamRate(0,90,listOf(60f,120f),120f))
  assertEquals(60,ClientSettings.streamRate(0,120,null,120f))
 }

 /** The owner's phone: 2412 x 1080, 60/90/120 Hz, a decoder that does 4K. Settings offers no more than its screen, and defaults to it. */
 @Test fun phone_picture_stops_at_its_own_screen(){
  val decoder=DecodeSupport(listOf("h264","hevc"),3840,2160,120,true,null)
  val sup=StreamSetup.phoneSupport(decoder,1080 to 2412)!!
  assertEquals(2412 to 1080,sup.maxWidth to sup.maxHeight)
  assertEquals(listOf(720,1080),ClientSettings.resolutions(sup.maxHeight).map{it.value})
  // Settings shows the sizes under the screen, then the screen's own size, the default.
  val screen=screenSize(sup)
  assertEquals(listOf("1280 × 720","2412 × 1080 (current screen)"),ClientSettings.resolutionChoices(screen).map{it.label})
  assertEquals(0,ClientSettings.resolutionChoice(0,screen));assertEquals(0,ClientSettings.resolutionChoice(1080,screen))
  assertEquals(1080,ClientSettings.resolution(0,sup.maxHeight))
  // A saved 4K reads as the screen, and the stream asks for no cap (the screen's own size).
  assertEquals(1080,ClientSettings.resolution(2160,sup.maxHeight))
  val s=ClientSettings(FakePrefs());s.changeResolution(2160);s.changeFps(120)
  StreamSetup.preferences(s,sup,listOf(60f,90f,120f)).let{assertEquals(null,it.maxHeight);assertEquals(120,it.maxFps)}
  s.changeResolution(720);assertEquals(720,StreamSetup.preferences(s,sup,listOf(60f)).maxHeight)
  assertEquals(listOf(30,60,90,120),ClientSettings.frameRates(sup.maxFps,listOf(60f,90f,120f)).map{it.value})
  // Unset follows the screen: shown as Display refresh, streamed at its 120 Hz.
  assertEquals(ClientSettings.DISPLAY_REFRESH,ClientSettings.frameRate(ClientSettings(FakePrefs()).fps,sup.maxFps,listOf(60f,90f,120f)))
  assertEquals(120,StreamSetup.preferences(ClientSettings(FakePrefs()),sup,listOf(60f,90f,120f),hz=120f).maxFps)
  // A decoder smaller than the screen keeps its own limit; unknown stays unknown.
  assertEquals(720,StreamSetup.phoneSupport(decoder.copy(maxWidth=1280,maxHeight=720),2412 to 1080)!!.maxHeight)
  assertEquals(decoder,StreamSetup.phoneSupport(decoder,null))
  assertEquals(null,StreamSetup.phoneSupport(null,2412 to 1080))
 }

 /** A saved 90 reaches the stream on a phone whose screen and decoder do 90; the TV's path keeps its list (no 90). */
 @Test fun a_saved_90_reaches_the_stream_on_a_90_hz_phone(){
  val s=ClientSettings(FakePrefs());s.changeFps(90)
  val sup=DecodeSupport(listOf("h264"),2400,1080,120,false,null)
  assertEquals(90,StreamSetup.preferences(s,sup,listOf(60f,90f)).maxFps)
  // A 60 Hz screen does not offer 90: the stream asks 60.
  assertEquals(60,StreamSetup.preferences(s,sup,listOf(60f)).maxFps)
  // The TV passes no refresh list and keeps its own outcome.
  assertEquals(60,StreamSetup.preferences(s,sup).maxFps)
  s.changeFps(120);assertEquals(120,StreamSetup.preferences(s,sup).maxFps)
 }

 @Test fun a_dragged_slider_lands_on_its_steps(){
  assertEquals(listOf(0,0,15,30,30),listOf(-1f,0f,0.5f,1f,2f).map(ClientSettings.DEADZONE::at))
  assertEquals(10,ClientSettings.DEADZONE.at(0.3f))
  val bitrate=SliderRange(ticks=ClientSettings.FIXED_BITRATES)
  assertEquals(listOf(5,360,45),listOf(0f,1f,0.45f).map(bitrate::at))
  // A drag and the track agree: each point sits where fraction() draws it.
  for(v in ClientSettings.FIXED_BITRATES)assertEquals(v,bitrate.at(bitrate.fraction(v)))
 }

 @Test fun phone_categories_hold_their_own_rows_and_say_when_they_apply(){
  val s=ClientSettings(FakePrefs())
  fun keys(g:List<RowGroup>)=g.flatMap{it.rows}.map{it.key}
  fun input()=phoneInputRows(s){}
  fun picture()=phonePictureRows(s,null,ClientSettings.frameRates(null),60,null)
  assertEquals(listOf("picture:resolution","picture:fps","picture:hdr","streaming:frame_pacing","streaming:match_refresh","picture:avoid_cutout","app:picture_fit"),keys(picture()))
  assertEquals(listOf("streaming:codec","streaming:auto_bitrate","streaming:max_bitrate","streaming:stream_audio","streaming:audio_channels","streaming:microphone","streaming:latency"),keys(streamingRows(s,null,"phone")))
  assertEquals(listOf("streaming:audio","streaming:system_audio_effects","streaming:audio_frame","streaming:fec"),streamingRows(s,null,"phone").flatMap{it.advanced}.map{it.key})
  // The controllers and the mouse are Input; the figures over the game are Stats.
  assertEquals(listOf("app:on_screen","app:haptics","app:strength","app:test_vibration","app:swap_face_buttons","app:swap_mouse_buttons","app:reverse_scroll","app:capture_mouse","app:touch_mode","app:touch_sensitivity","app:deadzone"),keys(input()))
  // Strength and its test only while something vibrates; the bar's place only while the bar is on.
  s.changeHaptics(HapticMode.OFF)
  assertEquals(listOf("app:on_screen","app:haptics","app:swap_face_buttons","app:swap_mouse_buttons","app:reverse_scroll","app:capture_mouse","app:touch_mode","app:touch_sensitivity","app:deadzone"),keys(input()))
  var pulses=0
  (phoneInputRows(ClientSettings(FakePrefs())){pulses++}.flatMap{it.rows}.first{it.key=="app:test_vibration"} as RowSpec.Link).open!!()
  assertEquals(1,pulses)
  val next=listOf("app:on_screen","app:haptics","app:swap_face_buttons","app:swap_mouse_buttons","app:reverse_scroll","app:touch_mode","app:touch_sensitivity","app:deadzone","app:picture_fit")
  (input()+picture()).flatMap{it.rows}.filter{it.key in next}.forEach{assertEquals(it.key,"Next play or resume",it.info.facts.toMap()["Takes effect"])}
  // The phone's own words.
  val words=(picture()+streamingRows(s,null,"phone")+input()).flatMap{it.all}.flatMap{listOf(it.info.title,it.info.text)+it.info.facts.flatMap{f->listOf(f.first,f.second)}}
  assertEquals(true,words.none{"TV" in it||Char(0x2014) in it||Regex("\\bPC\\b").containsMatchIn(it)||"computer" in it.lowercase()})
 }

 /** The TV's categories keep their rows: the phone's regrouping changes none of them. */
 @Test fun tv_pages_keep_their_rows(){
  val s=ClientSettings(FakePrefs()).apply{changeStats(true)}
  fun keys(g:List<RowGroup>)=g.map{it.id to it.rows.map{r->r.key}}
  assertEquals(listOf("playing" to listOf("app:stats","app:stats_position","streaming:stats_overlay")),keys(listOf(playingRows(s))))
  assertEquals(listOf("display" to listOf("picture:resolution","picture:fps","picture:hdr","streaming:frame_pacing","streaming:match_refresh")),keys(pictureRows(s,null,"TV")))
  // each group's main rows, and the rows of its Advanced page.
  assertEquals(listOf("video" to listOf("streaming:codec","streaming:auto_bitrate","streaming:max_bitrate"),"audio" to listOf("streaming:stream_audio","streaming:audio_channels","streaming:microphone"),"delivery" to listOf("streaming:latency")),
   keys(streamingRows(s,null,"TV")))
  assertEquals(listOf("audio" to listOf("streaming:audio","streaming:system_audio_effects","streaming:audio_frame"),"delivery" to listOf("streaming:fec")),
   streamingRows(s,null,"TV").filter{it.advanced.isNotEmpty()}.map{it.id to it.advanced.map{r->r.key}})
  assertTrue(pictureRows(s,null,"TV").all{it.advanced.isEmpty()})
  // No row of a removed setting is left anywhere, on either device.
  val all=(listOf(playingRows(s))+pictureRows(s,null,"TV")+streamingRows(s,chromaSupport,"TV")+phonePictureRows(s,null,ClientSettings.frameRates(null),60,null)+phoneInputRows(s){}).flatMap{it.all}.map{it.key}.toSet()
  for(gone in REMOVED_ROWS)assertFalse(gone,gone in all)
  // The Latency row says the late packet window it sets.
  assertEquals("40 ms",streamingRows(s,null,"TV").last().rows.first().info.facts.toMap()["Late packet window"])
  // Maximum bitrate bounds Automatic only: it shows while Automatic is on, the fixed value while it is off.
  s.changeBitrateMbps(45)
  assertEquals(listOf("streaming:codec","streaming:auto_bitrate","streaming:bitrate"),streamingRows(s,null,"TV").first().rows.map{it.key})
  s.changeAutoBitrate(true)
  for(device in listOf("TV","phone")){
   val max=streamingRows(s,null,device).first().rows.first{it.key=="streaming:max_bitrate"} as RowSpec.Pick<*>
   assertEquals(listOf("Maximum bitrate",0,ClientSettings.MAX_BITRATES),listOf(max.info.title,max.value,max.choices))
   assertEquals(mapOf("Default" to "Automatic","Takes effect" to "Next play or resume"),max.info.facts.toMap())
  }
  // Chroma only where a decoder here reports 4:4:4, on Video's Advanced page.
  val chroma=DecodeSupport(listOf("h264","hevc"),3840,2160,60,true,null,chroma444=true)
  for(device in listOf("TV","phone")){
   assertEquals(listOf("streaming:chroma"),streamingRows(s,chroma,device).first().advanced.map{it.key})
   assertEquals(emptyList<String>(),streamingRows(s,chroma.copy(chroma444=false),device).first().advanced.map{it.key})
  }
  assertEquals(true,pictureRows(s,null,"TV").flatMap{it.rows}.filter{it.key!="streaming:frame_pacing"}.all{"TV" in it.info.text})
 }
 private companion object {
  /** Rows the owner removed on 25 November 2026. */
  val REMOVED_ROWS=listOf("picture:custom_size","picture:custom_fps","streaming:exact_bitrate","streaming:metered_cap","streaming:ten_bit_sdr","streaming:full_range",
   "streaming:decoder_operating_rate","streaming:video_transport","streaming:fec_scheme","streaming:packet_size","streaming:audio_fec","streaming:loss_recovery","streaming:late_window",
   "streaming:early_loss","streaming:frame_cap","streaming:video_decoder","streaming:pacing","streaming:game_mode","streaming:refresh_reduction","streaming:drift_guard")
 }
}
