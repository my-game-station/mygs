package app.mygs.core.settings

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import app.mygs.core.emulator.*
import app.mygs.core.panel.*
import app.mygs.core.stream.*

class SettingsLogicTest {
 @Test fun host_words_trim_old_reconnect_advice(){
  assertEquals("The host is busy",hostWords("The host is busy. Reconnect to try again."))
  assertEquals("This game is running with a different picture mode",hostWords("This game is running with a different picture mode."))
 }

 @Test fun low_latency_is_the_default_and_a_saved_choice_stays(){
  assertEquals("low",ClientSettings(FakePrefs()).latency)
  val prefs=FakePrefs();ClientSettings(prefs).changeLatency("balanced")
  assertEquals("balanced",ClientSettings(prefs).latency)
 }

 /** The host decides the audio codec and error correction at each attach, so a resume carries them as it carries the bitrate. */
 @Test fun a_resume_keeps_the_running_games_picture_and_takes_bitrate_audio_and_error_correction_from_settings(){
  val old=JSONObject("""{"current":[3840,2160],"supported":[[3840,2160,60]],"codecs":["hevc","h264"],"hdr":true,"hdr_codecs":["hevc"],"preferred_codec":"hevc","bitrate_kbps":null,"adaptive_bitrate":true,"max_fps":60,"max_height":null,"audio_codec":"opus","fec":false}""")
  val wanted=JSONObject("""{"current":[1920,1080],"supported":[[1920,1080,30]],"codecs":["h264"],"hdr":false,"hdr_codecs":[],"preferred_codec":"h264","bitrate_kbps":50000,"adaptive_bitrate":false,"max_fps":30,"max_height":1080,"audio_codec":"raw_pcm","fec":true}""")
  val sent=StreamSetup.forResume(old,wanted)
  for(key in listOf("current","supported","codecs","hdr","hdr_codecs","preferred_codec","max_fps","max_height"))assertEquals(key,old.get(key).toString(),sent.get(key).toString())
  assertEquals(50_000,sent.getInt("bitrate_kbps"));assertFalse(sent.getBoolean("adaptive_bitrate"));assertEquals("raw_pcm",sent.getString("audio_codec"));assertTrue(sent.getBoolean("fec"))
  // Nothing added, the session's own display untouched, and a choice Settings does not make is sent as none.
  assertEquals(old.length(),sent.length());assertEquals("opus",old.getString("audio_codec"))
  assertTrue(StreamSetup.forResume(old,JSONObject()).let{it.isNull("audio_codec")&&it.isNull("fec")&&it.isNull("bitrate_kbps")})
 }
}

class ExtensionRowsTest {
 @Test fun extension_rows_list_each_answering_hosts_extensions(){
  val pane=ExtensionPane({_,_,_,_,_->PanelReply(200,"""{"extensions":[{"id":"kytyps5","name":"KytyPS5","version":"0.7.0","status":"ready"}]}""")},{it()},{it()},{},{_,_->})
  assertEquals("Checking",extensionsQuiet(true,pane,listOf("h")))
  pane.load(listOf("h"))
  val groups=extensionRows(pane,{"Den"},"phone"){}
  assertEquals(listOf("host:h"),groups.map{it.id});assertEquals("Den",groups.single().title)
  val row=groups.single().rows.single() as RowSpec.Link
  assertEquals(extensionRow("h","kytyps5"),row.key);assertEquals("0.7.0 · Ready",row.value)
  assertEquals("No host paired",extensionsQuiet(false,pane,emptyList()))
  assertEquals("No host online",extensionsQuiet(true,pane,emptyList()))
 }
}
