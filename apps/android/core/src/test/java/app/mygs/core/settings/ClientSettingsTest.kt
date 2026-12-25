package app.mygs.core.settings

import app.mygs.core.library.Game
import app.mygs.core.library.buildTitles
import app.mygs.core.library.copyKey
import app.mygs.core.stream.StreamSetup
import app.mygs.core.virtual.OnScreen
import app.mygs.receiver.StreamPreferences
import app.mygs.receiver.HapticMode
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ClientSettingsTest {
 @Test fun remembered_variants_round_trip_in_order_and_drop_single_copies(){
  val prefs=FakePrefs()
  val settings=ClientSettings(prefs)
  assertEquals(emptyList<String>(),settings.playFirst)
  val game=Game("den","1","Hades","",true,true,false,"steam",false)
  val copy=game.copy(hostId="deck")
  val other=game.copy(id="2",name="Portal")
  val otherCopy=other.copy(hostId="deck")
  val (hades,portal)=buildTitles(listOf(game,copy,other,otherCopy))
  settings.rememberVariant(hades,copy)
  settings.rememberVariant(portal,other)
  settings.rememberVariant(hades,game)
  val restored=ClientSettings(prefs)
  assertEquals(listOf(game.copyKey,other.copyKey),restored.playFirst)
  restored.prunePlayFirst(listOf(hades.copy(copies=listOf(game)),portal))
  assertEquals(listOf(other.copyKey),ClientSettings(prefs).playFirst)
 }

 @Test fun remembering_variants_keeps_only_the_most_recent_256(){
  val prefs=FakePrefs()
  val settings=ClientSettings(prefs)
  val keys=(1..257).map{i->
   val game=Game("den","$i","Game $i","",true,true,false,"steam",false)
   val title=buildTitles(listOf(game,game.copy(hostId="deck"))).single()
   settings.rememberVariant(title,game)
   game.copyKey
  }
  assertEquals(keys.asReversed().take(256),ClientSettings(prefs).playFirst)
 }

 @Test fun diagnosticOverlayDefaultsOffAndPersistsWhenToggled(){
  val prefs=FakePrefs()
  assertFalse(ClientSettings(prefs).statsOverlay)
  ClientSettings(prefs).changeStatsOverlay(true)
  assertTrue(ClientSettings(prefs).statsOverlay)
 }

 @Test fun explicitLegacyFecValuesKeepTheirMeaning(){
  val prefs=FakePrefs()
  assertEquals("adaptive",ClientSettings(prefs).fecMode)
  prefs.edit().putBoolean("fec",true).apply()
  assertEquals("on",ClientSettings(prefs).fecMode)
  prefs.edit().putBoolean("fec",false).apply()
  assertEquals("off",ClientSettings(prefs).fecMode)
  ClientSettings(prefs).changeFec("adaptive")
  assertEquals("adaptive",ClientSettings(prefs).fecMode)
 }

 /** Chroma, Stream audio and Audio packet length: today's stream by default, each choice saved and sent, an unknown value read as the default. */
 @Test fun chroma_and_audio_choices_reach_the_stream(){
  val prefs=FakePrefs()
  val first=StreamSetup.preferences(ClientSettings(prefs))
  assertEquals(listOf(false,true,5),listOf(first.chroma444,first.audio,first.audioFrameMs))
  ClientSettings(prefs).apply{changeChroma("444");changeStreamAudio(false);changeAudioFrame("10")}
  val s=ClientSettings(prefs)
  val p=StreamSetup.preferences(s)
  assertEquals(listOf(true,false,10),listOf(p.chroma444,p.audio,p.audioFrameMs))
  val resume=StreamSetup.forResume(JSONObject().put("audio",true).put("audio_frame_ms",5),StreamSetup.attach(s))
  assertEquals(listOf(false,10),listOf(resume.get("audio"),resume.get("audio_frame_ms")))
  prefs.edit().putString("chroma","422").putString("audio_frame","20").apply()
  ClientSettings(prefs).let{assertEquals(listOf("420","5"),listOf(it.chroma,it.audioFrame))}
 }

 /** streaming.max_bitrate: Automatic sends nothing; a chosen value is saved, sent with the launch and each attach, and a change attaches the stream again. */
 @Test fun the_maximum_bitrate_reaches_the_stream_request_only_when_chosen(){
  val prefs=FakePrefs();val s=ClientSettings(prefs)
  val before=StreamSetup.attach(s)
  assertEquals(0,s.maxBitrateMbps);assertEquals(null,StreamSetup.preferences(s).maxBitrateMbps);assertFalse(before.has("max_bitrate_mbps"))
  // Only the listed values are taken.
  s.changeMaxBitrate(50);s.changeMaxBitrate(45)
  assertEquals(50,ClientSettings(prefs).maxBitrateMbps);assertEquals(50,StreamSetup.preferences(s).maxBitrateMbps)
  val attach=StreamSetup.attach(s)
  assertEquals(50,attach.getInt("max_bitrate_mbps"))
  assertFalse(StreamSetup.sameAttach(before,attach))
  val resume=StreamSetup.forResume(JSONObject().put("bitrate_kbps",JSONObject.NULL),attach)
  assertEquals(50,resume.getInt("max_bitrate_mbps"));assertTrue(StreamSetup.sameAttach(resume,attach))
  // Back on Automatic the next attach drops it.
  s.changeMaxBitrate(0)
  assertFalse(StreamSetup.forResume(resume,StreamSetup.attach(s)).has("max_bitrate_mbps"))
  // A saved value that is not a choice reads as Automatic.
  prefs.edit().putInt("max_bitrate_mbps",45).apply()
  assertEquals(0,ClientSettings(prefs).maxBitrateMbps)
 }

 /** MyGS fixes the delivery choices; each stream request still carries them, so a 0.31.0 host reads what it always did. */
 @Test fun the_fixed_delivery_values_are_sent_whatever_is_stored(){
  // What a 0.31.0 build stored for the removed settings is ignored, never an error.
  val store=FakePrefs()
  store.edit().putString("video_transport","quic").putString("loss_recovery","wait").putInt("late_window_ms",160).putString("frame_cap","off").putBoolean("pacing",false)
   .putBoolean("early_loss",false).putBoolean("audio_fec",false).putBoolean("game_mode",false).putString("fec_scheme","xor").putString("packet_size","auto")
   .putBoolean("ten_bit_sdr",true).putBoolean("full_range",true).putBoolean("drift_guard",true).putString("video_decoder","software").putBoolean("decoder_operating_rate",true)
   .putInt("metered_cap_mbps",5).apply()
  for(settings in listOf(ClientSettings(FakePrefs()),ClientSettings(store))){
   val prefs=StreamSetup.preferences(settings)
   assertEquals(true,settings.fec)
   assertEquals(listOf("udp","request",40,"single",true,true,true,true,"standard",null,false,false,false,null),
    listOf(prefs.videoTransport,prefs.lossRecovery,prefs.lateWindowMs,prefs.frameCap,prefs.pacing,prefs.gameMode,prefs.earlyLoss,prefs.audioFec,prefs.packetSize,prefs.fecScheme,
     prefs.tenBitSdr,prefs.fullRange,prefs.driftGuard,prefs.bitrateKbps))
   val attach=StreamSetup.forResume(JSONObject(),StreamSetup.attach(settings))
   assertEquals(listOf("udp","request",40,"single",true,true,true,"standard"),
    listOf("video_transport","loss_recovery","late_window_ms","frame_cap","pacing","early_loss","audio_fec","packet_size").map(attach::get))
   assertFalse(attach.has("fec_scheme")||attach.has("game_mode"))
  }
  assertEquals(true,StreamPreferences().fec)
 }

 /** The late packet window has no row: 40, 80 or 120 ms by Latency, in the launch and in each attach. */
 @Test fun the_late_packet_window_follows_latency(){
  val s=ClientSettings(FakePrefs())
  for((latency,ms) in listOf("low" to 40,"balanced" to 80,"quality" to 120)){
   s.changeLatency(latency)
   assertEquals(ms,s.lateWindowMs);assertEquals(ms,StreamSetup.preferences(s).lateWindowMs);assertEquals(ms,StreamSetup.attach(s).getInt("late_window_ms"))
  }
  // A Latency change is a delivery change: the stream attaches again.
  val quality=StreamSetup.attach(s);s.changeLatency("low")
  assertFalse(StreamSetup.sameDelivery(quality,StreamSetup.attach(s)))
 }

 /** One Match refresh rate with three values; the two old switches are read once and removed. */
 @Test fun match_refresh_rate_is_one_choice_migrated_once_from_the_two_switches(){
  assertEquals("match",ClientSettings(FakePrefs()).matchRefreshMode)
  for((old,mode) in listOf((false to false) to "off",(false to true) to "off",(true to false) to "match",(true to true) to "lower")){
   val prefs=FakePrefs();prefs.edit().putBoolean("match_refresh",old.first).putBoolean("refresh_reduction",old.second).apply()
   val s=ClientSettings(prefs)
   assertEquals("$old",mode,s.matchRefreshMode)
   assertEquals(listOf(mode!="off",mode=="lower"),listOf(s.matchRefresh,s.refreshReduction))
   assertEquals(mode,prefs.getString("match_refresh_mode",null));assertFalse(prefs.contains("match_refresh")||prefs.contains("refresh_reduction"))
   // Again changes nothing, and a later choice is kept.
   assertEquals(mode,ClientSettings(prefs).matchRefreshMode)
   s.changeMatchRefresh("lower");s.changeMatchRefresh("sometimes")
   assertEquals("lower",ClientSettings(prefs).matchRefreshMode)
  }
  // Only Allow refresh rate reduction was ever stored: match was on by default.
  val prefs=FakePrefs();prefs.edit().putBoolean("refresh_reduction",true).apply()
  assertEquals("lower",ClientSettings(prefs).matchRefreshMode)
  // A stored choice wins over a leftover switch.
  prefs.edit().putBoolean("match_refresh",false).apply()
  assertEquals("lower",ClientSettings(prefs).matchRefreshMode);assertFalse(prefs.contains("match_refresh"))
 }

 /** Video codec's Auto is always offered and names what it resolved to where that is known. */
 @Test fun auto_names_the_codec_it_resolved_to(){
  assertEquals(listOf("auto","hevc"),ClientSettings.codecs(listOf("hevc")).map{it.value})
  assertEquals("Auto",ClientSettings.codecs(null).first().label)
  assertEquals(listOf("Auto (HEVC)","H.264","HEVC","AV1"),ClientSettings.codecs(null,"hevc").map{it.label})
  assertEquals("Auto",ClientSettings.autoCodecLabel("auto"));assertEquals("Auto",ClientSettings.autoCodecLabel("vp9"))
  val prefs=FakePrefs();val s=ClientSettings(prefs)
  assertNull(s.lastCodec)
  s.noteCodec("auto");s.noteCodec("vp9");assertNull(s.lastCodec)
  s.noteCodec("av1")
  // Another object over the same store reads it: the phone's Settings and its playing game.
  assertEquals("av1",ClientSettings(prefs).lastCodec)
  val row=streamingRows(ClientSettings(prefs),null,"TV").first{it.id=="video"}.rows.first{it.key=="streaming:codec"} as RowSpec.Pick<*>
  assertEquals("Auto (AV1)",row.choices.first().label)
 }

 @Test fun tvDefaultsToShelf(){
  assertEquals("shelf",ClientSettings(FakePrefs(),tv=true).libraryLayout)
  val prefs=FakePrefs();ClientSettings(prefs,tv=true).changeLibraryLayout("grid")
  assertEquals("grid",ClientSettings(prefs,tv=true).libraryLayout)
 }

 @Test fun tvReadsDetailsAsShelf(){
  val prefs=FakePrefs().apply{map["library_layout"]="details"}
  assertEquals("shelf",ClientSettings(prefs,tv=true).libraryLayout)
 }

 @Test fun tvRejectsDetails(){
  val prefs=FakePrefs();val s=ClientSettings(prefs,tv=true)
  // Nor any other id this build does not know.
  s.changeLibraryLayout("details");s.changeLibraryLayout("carousel")
  assertEquals("shelf",s.libraryLayout);assertFalse(prefs.contains("library_layout"))
 }

 @Test fun theTvsLayouts(){
  assertEquals(listOf("shelf","grid"),ClientSettings.TV_LIBRARY_LAYOUTS.map{it.value})
 }

 @Test fun the_phones_flip_a_b_becomes_swap_face_buttons_once(){
  val prefs=FakePrefs();prefs.map["flip_ab"]=true
  assertEquals(true,ClientSettings(prefs).swapFaceButtons)
  assertEquals(true,prefs.map["swap_face_buttons"]);assertFalse("flip_ab" in prefs.map)
  ClientSettings(prefs).changeSwapFaceButtons(false)
  assertEquals(false,ClientSettings(prefs).swapFaceButtons)
 }

 @Test fun phone_defaults(){
  val s=ClientSettings(FakePrefs())
  assertEquals(OnScreen.AUTO,s.onScreen);assertEquals(HapticMode.BOTH,s.haptics);assertEquals(2,s.strength)
  assertEquals(false,s.swapFaceButtons);assertEquals(false,s.swapMouseButtons);assertEquals(false,s.reverseScroll);assertEquals(5,s.deadzone);assertEquals("fit",s.pictureFit)
  assertEquals(false,s.pictureInPicture)
 }

 @Test fun language_is_saved_and_an_unknown_one_follows_the_device(){
  val prefs=FakePrefs();val s=ClientSettings(prefs)
  assertEquals("",s.language)
  s.changeLanguage("ar");s.changeLanguage("xx")
  assertEquals("ar",ClientSettings(prefs).language)
  prefs.map["language"]="tlh"
  assertEquals("",ClientSettings(prefs).language)
  assertEquals(listOf("","en","ar"),AppLanguage.CHOICES.map{it.value})
  assertEquals("ar",AppLanguage.resolve("","ar-EG"));assertEquals("ar",AppLanguage.resolve("ar","en-US"));assertEquals("en",AppLanguage.resolve("","de-DE"));assertEquals("en",AppLanguage.resolve("en","ar"))
 }

 @Test fun a_page_read_carries_the_language_and_english_sends_nothing(){
  assertEquals("{\"locale\":\"ar\"}",AppLanguage.pageBody("GET","/mygs/v1/games/abc/page","ar").toString())
  // English is the request an older host has always had; only a page read carries the field.
  assertEquals(null,AppLanguage.pageBody("GET","/mygs/v1/games/abc/page","en"))
  assertEquals(null,AppLanguage.pageBody("PUT","/mygs/v1/games/abc/values","ar"))
  assertEquals(null,AppLanguage.pageBody("GET","/mygs/v1/jobs","ar"))
 }

 @Test fun touch_mode_and_sensitivity_are_saved_and_unknown_values_fall_back(){
  val prefs=FakePrefs();val s=ClientSettings(prefs)
  assertEquals("trackpad",s.touchMode);assertEquals(100,s.touchSensitivity)
  s.changeTouchMode("direct");s.changeTouchSensitivity(150);s.changeTouchMode("hover");s.changeTouchSensitivity(160);s.changeTouchSensitivity(25)
  assertEquals("direct",ClientSettings(prefs).touchMode);assertEquals(150,ClientSettings(prefs).touchSensitivity)
  prefs.map["touch_mode"]="hover";prefs.map["touch_sensitivity"]=999
  assertEquals("trackpad",ClientSettings(prefs).touchMode);assertEquals(100,ClientSettings(prefs).touchSensitivity)
 }

 @Test fun phone_choices_are_saved_and_unknown_values_fall_back(){
  val prefs=FakePrefs();val s=ClientSettings(prefs)
  s.changeOnScreen(OnScreen.OFF);s.changeHaptics(HapticMode.PHONE);s.changeStrength(3);s.changePictureInPicture(true)
  s.changeOnScreen(OnScreen.BOTH);assertEquals(OnScreen.BOTH,ClientSettings(prefs).onScreen);s.changeOnScreen(OnScreen.OFF)
  s.changeSwapFaceButtons(true);s.changeSwapMouseButtons(true);s.changeReverseScroll(true);s.changeDeadzone(15);s.changePictureFit("stretch")
  val r=ClientSettings(prefs)
  assertEquals(OnScreen.OFF,r.onScreen);assertEquals(HapticMode.PHONE,r.haptics);assertEquals(3,r.strength);assertEquals(true,r.pictureInPicture)
  assertEquals(true,r.swapFaceButtons);assertEquals(true,r.swapMouseButtons);assertEquals(true,r.reverseScroll);assertEquals(15,r.deadzone);assertEquals("stretch",r.pictureFit)
  // Out of range or unknown: not saved, and a stored one this build does not know reads as the default.
  r.changeStrength(4);r.changeDeadzone(35);r.changeDeadzone(7);r.changePictureFit("zoom")
  assertEquals(3,ClientSettings(prefs).strength);assertEquals(15,ClientSettings(prefs).deadzone);assertEquals("stretch",ClientSettings(prefs).pictureFit)
  prefs.map["on_screen"]="sometimes";prefs.map["haptics"]="loud";prefs.map["haptic_strength"]=9;prefs.map["deadzone"]=99;prefs.map["picture_fit"]="zoom"
  val d=ClientSettings(prefs)
  assertEquals(OnScreen.AUTO,d.onScreen);assertEquals(HapticMode.BOTH,d.haptics);assertEquals(2,d.strength);assertEquals(5,d.deadzone);assertEquals("fit",d.pictureFit)
 }

 @Test fun retired_motion_source_is_removed_from_old_preferences(){
  val prefs=FakePrefs();prefs.map["motion_source"]="phone";prefs.map["deadzone"]=15
  repeat(2){assertEquals(15,ClientSettings(prefs).deadzone);assertEquals(false,prefs.contains("motion_source"))}
 }

 @Test fun strength_maps_to_its_gain(){
  assertEquals(listOf(0.45f,0.70f,1.0f),(1..3).map(ClientSettings::hapticGain))
  assertEquals(0.70f,ClientSettings.hapticGain(0))
 }

 /** A TV's saved settings read exactly as before: the phone's keys are new and the TV never writes them. */
 @Test fun old_tv_settings_still_read(){
  val prefs=FakePrefs()
  prefs.map.putAll(mapOf("resolution" to 1080,"fps" to 120,"codec" to "hevc","bitrate_mbps" to 45,"hdr" to false,"sounds" to false,"volume" to 30,
   "reduced_motion" to true,"stats" to false,"stats_position" to "bottom_right","capture" to "direct","audio_codec" to "pcm","latency" to "quality","fec" to true))
  val before=prefs.map.toMap()
  val s=ClientSettings(prefs)
  assertEquals(listOf<Any>(1080,120,"hevc",45,false,false,30,true,false,"bottom_right","pcm","quality",true),
   listOf(s.resolution,s.fps,s.codec,s.bitrateMbps,s.hdr,s.sounds,s.volume,s.reducedMotion,s.stats,s.barPosition,s.audioCodec,s.latency,s.fec))
  assertEquals(before,prefs.map)
  assertEquals(OnScreen.AUTO,s.onScreen);assertEquals(HapticMode.BOTH,s.haptics);assertEquals(2,s.strength);assertEquals("fit",s.pictureFit)
 }
}
