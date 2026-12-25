package app.mygs.core.settings

import app.mygs.core.stream.StreamSetup
import app.mygs.receiver.DecodeSupport
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class PictureChoicesTest {
 @Test fun a_saved_rate_or_size_is_checked(){
  val s=ClientSettings(FakePrefs())
  s.changeFps(500);assertEquals(0,s.fps)
  s.changeFps(75);assertEquals(75,s.fps)
  s.changeFps(ClientSettings.DISPLAY_REFRESH);assertEquals(ClientSettings.DISPLAY_REFRESH,s.fps)
 }

 @Test fun the_phone_lists_the_rates_its_screen_shows(){
  fun rates(max:Int?,hz:List<Float>)=ClientSettings.frameRates(max,hz).map{it.value}
  assertEquals(listOf(30,50,60),rates(120,listOf(50f,60f)))
  assertEquals(listOf(30,60,75,144),rates(240,listOf(60f,75f,144f)))
  // Above 120 only when the decoder reaches it too.
  assertEquals(listOf(30,60,120),rates(120,listOf(60f,120f,144f)))
  // The TV keeps its list.
  assertEquals(listOf(30,60,120),ClientSettings.frameRates(120).map{it.value})
 }

 @Test fun display_refresh_and_typed_rates_reach_the_stream(){
  // A typed rate is kept while the decoder reaches it.
  assertEquals(75,ClientSettings.frameRate(75,120));assertEquals(60,ClientSettings.frameRate(75,60))
  assertEquals(100,ClientSettings.frameRate(100,120,listOf(60f)))
  // A listed rate this screen does not offer falls back as before.
  assertEquals(60,ClientSettings.frameRate(90,120,listOf(60f,120f)))
  // Display refresh is the screen's own rate, held to the decoder; unknown is 60.
  assertEquals(ClientSettings.DISPLAY_REFRESH,ClientSettings.frameRate(ClientSettings.DISPLAY_REFRESH,120))
  assertEquals(75,ClientSettings.streamRate(ClientSettings.DISPLAY_REFRESH,120,null,74.97f))
  assertEquals(60,ClientSettings.streamRate(ClientSettings.DISPLAY_REFRESH,60,listOf(60f,120f),120f))
  assertEquals(60,ClientSettings.streamRate(ClientSettings.DISPLAY_REFRESH,120,null,null))
  val s=ClientSettings(FakePrefs());s.changeFps(ClientSettings.DISPLAY_REFRESH)
  val sup=DecodeSupport(listOf("h264"),1920,1080,120,false,null)
  assertEquals(50,StreamSetup.preferences(s,sup,hz=50f).maxFps)
  // The row offers Display refresh first, and a typed rate not in the list.
  assertEquals(listOf(-1,30,60,120,75),frameRateChoices(ClientSettings.frameRates(120),75).map{it.value})
 }

 @Test fun sizes_below_720p_and_the_cutout(){
  assertEquals(listOf(720,1080),ClientSettings.resolutions(1080).map{it.value})
  // A size below 720 an older build saved streams at the screen's size.
  val s=ClientSettings(FakePrefs());s.changeResolution(540)
  assertNull(StreamSetup.preferences(s,DecodeSupport(listOf("h264"),1920,1080,60,false,null)).maxHeight)
  // The four sizes, the screen's own marked as the default (kept as 0, this device's screen).
  assertEquals(listOf("1280 × 720","1920 × 1080","2560 × 1440","3840 × 2160 (current screen)"),ClientSettings.resolutionChoices(3840 to 2160).map{it.label})
  assertEquals(listOf(720,1080,1440,0),ClientSettings.resolutionChoices(3840 to 2160).map{it.value})
  assertEquals(0,ClientSettings.resolutionChoice(0,3840 to 2160));assertEquals(1080,ClientSettings.resolutionChoice(1080,3840 to 2160))
  assertEquals(2298 to 1080,ClientSettings.withoutCutout(1080 to 2400,101))
  assertEquals(2400 to 1080,ClientSettings.withoutCutout(2400 to 1081,0))
  assertNull(ClientSettings.withoutCutout(100 to 60,50))
 }

}
