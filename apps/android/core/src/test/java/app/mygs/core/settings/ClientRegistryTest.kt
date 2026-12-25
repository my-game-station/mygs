package app.mygs.core.settings

import app.mygs.receiver.DecodeSupport
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ClientRegistryTest {
 /** Every registry key with an `Android tv_settings <pref>` store (core/src/settings_registry.rs, 21 December 2026). */
 private val androidKeys=setOf("app.language","appearance.reduced_motion","appearance.library_layout","appearance.sounds",
  "appearance.sound_volume","updates.check_host","display.resolution","display.fps","display.hdr","display.aspect",
  "streaming.video_codec","streaming.bitrate","streaming.max_bitrate","streaming.audio_codec","streaming.audio_channels",
  "streaming.system_audio_effects","streaming.microphone","streaming.audio","streaming.audio_frame","streaming.latency",
  "streaming.fec","streaming.stats_overlay","streaming.frame_pacing","streaming.match_refresh","streaming.chroma",
  "input.swap_face_buttons","streaming.swap_mouse_buttons","streaming.reverse_scroll","input.xbox_usb_driver",
  "input.touch_mode","input.touch_sensitivity","input.deadzone","input.capture_mouse","streaming.stats_bar",
  "streaming.stats_position","input.on_screen","input.haptics","input.haptic_strength","display.avoid_cutout",
  "app.picture_in_picture")

 @Test fun every_android_store_is_read_and_written(){
  val s=ClientSettings(FakePrefs())
  assertEquals(androidKeys,s.registryValues().keys)
  // Each value, written back, is taken by its own setter (fps is unset on a fresh device).
  for((key,value) in s.registryValues())if(value!=null)assertTrue(key,s.applyRegistry(key,value))
  assertFalse(s.applyRegistry("hosting.port",48189))
 }

 @Test fun device_reply_applies_to_the_same_pref(){
  val prefs=FakePrefs();val s=ClientSettings(prefs)
  assertTrue(s.applyRegistry("streaming.bitrate",30))
  assertEquals(30,prefs.map["bitrate_mbps"])
  // An option's JSON text from a cached page is taken too.
  assertTrue(s.applyRegistry("display.fps","60"))
  assertEquals(60,prefs.map["fps"])
  assertTrue(s.applyRegistry("display.resolution","1920x1080"))
  assertEquals(1080,prefs.map["resolution"])
  assertTrue(s.applyRegistry("display.resolution","current"))
  assertEquals(0,prefs.map["resolution"])
  assertTrue(s.applyRegistry("app.language","system"))
  assertEquals("",prefs.map["language"])
  assertTrue(s.applyRegistry("input.haptics","phone"))
  assertEquals("phone",prefs.map["haptics"])
  assertEquals("phone",ClientSettings(prefs).registryValues()["input.haptics"])
 }

 @Test fun old_boolean_fec_pref_reads_as_registry_value(){
  val prefs=FakePrefs();prefs.edit().putBoolean("fec",true).apply()
  assertEquals("on",ClientSettings(prefs).registryValues()["streaming.fec"])
  prefs.edit().putBoolean("fec",false).apply()
  assertEquals("off",ClientSettings(prefs).registryValues()["streaming.fec"])
  assertEquals("system",ClientSettings(prefs).registryValues()["app.language"])
  assertEquals("current",ClientSettings(prefs).registryValues()["display.resolution"])
 }

 @Test fun facts_carry_what_the_host_trims_by(){
  val f=deviceFacts(DecodeSupport(listOf("h264","hevc"),1920,1080,60,false,"No HDR screen",chroma444=true),listOf(60,90),true,"hevc")
  assertEquals(60,f.getInt("max_fps"))
  assertEquals("[1920,1080]",f.getJSONArray("screen").toString())
  assertEquals("[\"h264\",\"hevc\"]",f.getJSONArray("codecs").toString())
  assertTrue(f.getBoolean("chroma444"))
  assertEquals("No HDR screen",f.getString("hdr_unavailable"))
  assertEquals("[60,90]",f.getJSONArray("refresh_rates").toString())
  assertTrue(f.getBoolean("launcher"))
  assertEquals("hevc",f.getString("last_codec"))
 }
}
