package app.mygs.core.settings

import app.mygs.core.library.Game
import app.mygs.core.library.Title
import app.mygs.core.stream.StreamSetup
import org.junit.Assert.*
import org.junit.Test
import app.mygs.core.virtual.OnScreen

class GameStreamSettingsTest {
 private fun copy(host:String,id:Char)=Game(host,id.toString().repeat(64),"Portal 2","name:portal 2",true,true,false,"steam",false,"620")
 private val portal=Title("a:x","Portal 2",listOf(copy("a",'1')))
 private val other=Title("b:y","Hades",listOf(copy("b",'2').copy(name="Hades",sourceId="1145360")))

 @Test fun tv_input_policy_overrides_old_global_and_game_values(){
  val global=FakePrefs()
  ClientSettings(global).apply{
   changeSwapFaceButtons(true);changeSwapMouseButtons(true)
   changeReverseScroll(true);changeCaptureMouse(false);changeXboxUsbDriver("off")
  }
  val store=FakePrefs()
  val phone=GameStreamSettings(store,global)
  phone.forGame(portal).apply{changeSwapFaceButtons(true);changeCaptureMouse(false)}
  fun values(s:ClientSettings)=listOf(s.swapFaceButtons,s.swapMouseButtons,s.reverseScroll,s.captureMouse,s.xboxUsbDriver)
  assertEquals(listOf(true,true,true,false,"off"),values(phone.forGame(portal)))
  val fixed=listOf(false,false,false,true,"auto")
  assertEquals(fixed,values(ClientSettings(global,tv=true)))
  assertEquals(fixed,values(GameStreamSettings(store,global,tv=true).forGame(portal)))
  assertEquals(listOf(true,true,true,false,"off"),values(phone.forGame(portal)))
 }

 @Test fun a_game_reads_the_defaults_until_it_has_its_own_value() {
  val defaults=FakePrefs();val store=FakePrefs()
  ClientSettings(defaults).changeFps(30)
  val games=GameStreamSettings(store,defaults)
  assertEquals(30,games.forGame(portal).fps)
  assertFalse(games.custom(portal))
  games.forGame(portal).changeFps(120)
  assertEquals(120,games.forGame(portal).fps)
  assertTrue(games.custom(portal))
  // Saved under the game's store identity; the defaults and other games keep theirs.
  assertEquals(120,store.map["steam:620#fps"])
  assertEquals(30,ClientSettings(defaults).fps)
  assertEquals(30,games.forGame(other).fps)
  // A default changed later still reaches every value the game has not changed.
  ClientSettings(defaults).changeCodec("hevc")
  assertEquals("hevc",games.forGame(portal).codec)
 }

 @Test fun a_value_that_is_not_a_games_own_goes_to_the_defaults() {
  val defaults=FakePrefs();val store=FakePrefs()
  val games=GameStreamSettings(store,defaults)
  games.forGame(portal).changeSounds(false)
  assertTrue(store.map.isEmpty())
  assertEquals(false,defaults.map["sounds"])
 }

 @Test fun use_defaults_drops_every_value_of_that_game_only() {
  val defaults=FakePrefs();val store=FakePrefs()
  val games=GameStreamSettings(store,defaults)
  games.forGame(portal).apply{changeHdr(false);changeBitrateMbps(60);changePictureFit("fill")}
  games.forGame(other).changeLatency("quality")
  games.reset(portal)
  assertFalse(games.custom(portal))
  val p=games.forGame(portal)
  assertTrue(p.hdr);assertEquals(0,p.bitrateMbps);assertEquals("fit",p.pictureFit)
  assertEquals("quality",games.forGame(other).latency)
 }

 /** what an older build stored for a game under a removed setting is not a value of its own any more. */
 @Test fun a_games_stored_copy_of_a_removed_setting_is_ignored() {
  val defaults=FakePrefs();val store=FakePrefs()
  store.edit().putString("steam:620#video_transport","quic").putString("steam:620#loss_recovery","wait").putInt("steam:620#late_window_ms",160)
   .putString("steam:620#frame_cap","off").putBoolean("steam:620#pacing",false).putBoolean("steam:620#game_mode",false).apply()
  val games=GameStreamSettings(store,defaults)
  assertFalse(games.custom(portal))
  val attach=StreamSetup.attach(games.forGame(portal))
  assertEquals(listOf("udp","request",40,"single",true),listOf("video_transport","loss_recovery","late_window_ms","frame_cap","pacing").map(attach::get))
  assertFalse(GameStreamSettings.KEYS.any{it in setOf("video_transport","loss_recovery","late_window_ms","frame_cap","pacing","game_mode")})
 }

 /** every play overlay row with a saved value is a game's own; the rest stay this device's. */
 @Test fun a_game_keeps_every_overlay_value_and_nothing_else() {
  assertEquals(setOf("resolution","fps","hdr","picture_fit","frame_pacing","match_refresh_mode","bitrate_mbps","max_bitrate_mbps","codec","latency",
   "chroma","fec","stream_audio","audio_channels","microphone","audio_codec","system_audio_effects","audio_frame",
   "deadzone","swap_face_buttons","capture_mouse","touch_mode","touch_sensitivity","stats","stats_position","stats_overlay"),GameStreamSettings.KEYS)
  val defaults=FakePrefs();val store=FakePrefs()
  val games=GameStreamSettings(store,defaults)
  games.forGame(portal).apply{changeOnScreen(OnScreen.OFF);changeSounds(false);changeXboxUsbDriver("off")}
  assertTrue(store.map.isEmpty())
 }

 @Test fun one_row_shows_and_drops_its_own_value() {
  val defaults=FakePrefs();val store=FakePrefs()
  val games=GameStreamSettings(store,defaults)
  val told=mutableListOf<Set<String>>()
  games.changed={_,_,keys->told+=keys}
  games.forGame(portal,portal.copies.first()).apply{changeDeadzone(20);changeStats(true)}
  // A view without a copy is not reported.
  games.forGame(portal).changeChroma("444")
  assertEquals(listOf(setOf("deadzone"),setOf("stats")),told)
  assertTrue(games.custom(portal,"app:deadzone"));assertFalse(games.custom(portal,"app:touch_mode"))
  games.reset(portal,"app:deadzone")
  assertFalse(games.custom(portal,"app:deadzone"));assertTrue(games.custom(portal,"app:stats"))
  assertEquals(5,games.forGame(portal).deadzone);assertTrue(games.forGame(portal).stats)
  // The cache is replaced as a whole.
  games.replace(portal,mapOf("codec" to "av1","stats_overlay" to true,"sounds" to false))
  assertEquals(mapOf<String,Any?>("codec" to "av1","stats_overlay" to true),games.values(portal))
 }

 /** On the phone the maximum is a game's own value like the bitrate it bounds; Settings hold the default. */
 @Test fun the_maximum_bitrate_is_a_games_own_beside_its_bitrate() {
  val defaults=FakePrefs();val store=FakePrefs()
  ClientSettings(defaults).changeMaxBitrate(50)
  val games=GameStreamSettings(store,defaults)
  assertEquals(50,games.forGame(portal).maxBitrateMbps)
  games.forGame(portal).changeMaxBitrate(30)
  assertEquals(30,StreamSetup.attach(games.forGame(portal)).getInt("max_bitrate_mbps"))
  assertEquals(50,ClientSettings(defaults).maxBitrateMbps);assertEquals(50,games.forGame(other).maxBitrateMbps)
  games.reset(portal)
  assertEquals(50,games.forGame(portal).maxBitrateMbps)
 }

 @Test fun each_attach_uses_the_games_values() {
  val defaults=FakePrefs();val store=FakePrefs()
  ClientSettings(defaults).changeBitrateMbps(20)
  val games=GameStreamSettings(store,defaults)
  games.forGame(portal).apply{changeBitrateMbps(90);changeAudioCodec("pcm");changeFec("on")}
  val g=games.forGame(portal)
  assertEquals(20_000,StreamSetup.preferences(games.forGame(other)).bitrateKbps)
  assertEquals(90_000,StreamSetup.preferences(g).bitrateKbps)
  val attach=StreamSetup.attach(g)
  assertEquals(90_000,attach.getInt("bitrate_kbps"));assertEquals("raw_pcm",attach.getString("audio_codec"));assertTrue(attach.getBoolean("fec"))
 }
}
