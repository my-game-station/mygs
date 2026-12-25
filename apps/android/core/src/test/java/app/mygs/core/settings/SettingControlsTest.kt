package app.mygs.core.settings

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import app.mygs.core.stream.*
import app.mygs.receiver.LatencyProfile

class SettingControlsTest {
 @Test fun a_choice_steps_through_its_list_and_stops_at_the_ends(){
  assertEquals(1,stepIndex(3,0,1));assertEquals(1,stepIndex(3,2,-1))
  assertEquals(null,stepIndex(3,0,-1));assertEquals(null,stepIndex(3,2,1))
  assertEquals(null,stepIndex(0,0,1));assertEquals(null,stepIndex(1,0,1))
 }

 @Test fun a_switch_toggles_on_a_and_takes_left_as_off_and_right_as_on(){
  assertEquals(false,switchKey(true,RowKey.LEFT));assertEquals(true,switchKey(false,RowKey.RIGHT))
  assertEquals(null,switchKey(false,RowKey.LEFT));assertEquals(null,switchKey(true,RowKey.RIGHT))
 }

 @Test fun a_stepped_slider_takes_only_its_marked_points(){
  val bitrate=SliderRange(ticks=ClientSettings.BITRATE_STEPS)
  assertEquals(5,bitrate.step(0,true));assertEquals(null,bitrate.step(0,false))
  assertEquals(240,bitrate.step(360,false));assertEquals(null,bitrate.step(360,true))
  // A value saved by an older build that is not a marked point moves to the next one that way.
  assertEquals(45,bitrate.step(40,true));assertEquals(30,bitrate.step(40,false))
  assertEquals(0f,bitrate.fraction(0));assertEquals(1f,bitrate.fraction(360))
  assertEquals(5f/12,bitrate.fraction(30),1e-6f);assertEquals(5f/12,bitrate.fraction(34),1e-6f)
  assertEquals(0f,SliderRange(ticks=listOf(7)).fraction(7))
 }

 @Test fun a_plain_slider_moves_by_its_step_inside_its_range(){
  val volume=SliderRange(0,100,5)
  assertEquals(85,volume.step(80,true));assertEquals(75,volume.step(80,false))
  assertEquals(100,volume.step(98,true));assertEquals(null,volume.step(100,true));assertEquals(null,volume.step(0,false))
  assertEquals(0.5f,volume.fraction(50));assertEquals(1f,volume.fraction(140));assertEquals(0f,SliderRange(5,5).fraction(5))
 }

 @Test fun a_list_opens_under_its_row_or_above_it_when_there_is_no_room(){
  assertEquals(104,menuTop(50,100,200,500,4))
  assertEquals(196,menuTop(400,450,200,500,4))
  assertEquals(100,menuTop(150,200,400,500,4))
  assertEquals(0,menuTop(10,60,600,500,4))
 }

 @Test fun streaming_settings_reach_each_attach(){
  val prefs=FakePrefs();val s=ClientSettings(prefs)
  StreamSetup.preferences(s).let{assertEquals("opus",it.audioCodec);assertEquals(true,it.fec)}
  assertEquals("low",LatencyProfile.parse(s.latency).id)
  s.changeAudioCodec("pcm");s.changeFec("on");s.changeLatency("quality")
  StreamSetup.preferences(s).let{assertEquals("raw_pcm",it.audioCodec);assertEquals(true,it.fec)}
  val again=ClientSettings(prefs)
  assertEquals("quality",again.latency);assertTrue(again.fec);assertEquals("pcm",again.audioCodec)
 }

 @Test fun stale_capture_preferences_do_not_affect_settings_or_launch(){
  for(value in listOf("auto","direct","compositor","compositor_gpu","obsolete",42)){
   val s=ClientSettings(FakePrefs().apply{map.putAll(mapOf("capture" to value,"latency" to "quality"))})
   assertEquals("quality",s.latency)
   StreamSetup.launchOptions("direct").let{assertEquals("direct",it.getString("launch_action"));assertFalse(it.has("capture"))}
   assertTrue(streamingRows(s,null,"phone").first().advanced.isEmpty())
  }
 }

 @Test fun the_removed_host_output_switches_are_dropped_from_old_prefs(){
  val prefs=FakePrefs();prefs.edit().putBoolean("show_on_host",true).putBoolean("host_audio",true).putBoolean("fec",true).apply()
  val s=ClientSettings(prefs)
  assertFalse(prefs.contains("show_on_host")||prefs.contains("host_audio"));assertTrue(s.fec)
  assertFalse(StreamSetup.launchOptions().has("host_output"))
 }

}
