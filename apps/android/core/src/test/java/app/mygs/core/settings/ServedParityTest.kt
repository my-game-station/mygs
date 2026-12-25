package app.mygs.core.settings

import app.mygs.core.stream.StreamSetup
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import app.mygs.receiver.LatencyProfile

/**
 * The Settings rows the phone and the TV drew themselves before the switch (host-described UI stage 1) against the
 * bundled served pages (`assets/settings/<form>.json`, generated from core/src/settings_registry.rs): each old row is
 * served with the same default, choices and scope, and the values the stream path still reads match them.
 */
class ServedParityTest {
 private fun bundle(form:String)=JSONObject(generateSequence(File(System.getProperty("user.dir")).absoluteFile){it.parentFile}
  .map{File(it,"apps/android/core/src/main/assets/settings/$form.json")}.first{it.isFile}.readText())
 /** Every served item of [form] by id, with its page and whether it is on an Advanced page. */
 private fun items(form:String):Map<String,JSONObject> {
  val pages=bundle(form).getJSONArray("pages")
  return buildMap{for(p in 0 until pages.length()){val sections=pages.getJSONObject(p).getJSONObject("page").getJSONArray("sections")
   for(i in 0 until sections.length()){val list=sections.getJSONObject(i).getJSONArray("items");for(j in 0 until list.length()){val item=list.getJSONObject(j);put(item.getString("id"),item)}}}}
 }
 private fun text(v:Any?)=when(v){null,JSONObject.NULL->"null";is Enum<*>->v.name.lowercase();else->"$v"}
 private fun options(item:JSONObject)=item.optJSONArray("options")?.let{a->(0 until a.length()).map{a.getJSONObject(it)}}.orEmpty()

 /** Today's rows (frozen 21 December 2026): old row key to registry key. Rows a fresh device hides (bitrate, bar position, chroma) are checked by their switch. */
 private val app=mapOf("app:library_layout" to "appearance.library_layout","app:motion" to "appearance.reduced_motion","app:language" to "app.language",
  "app:sounds" to "appearance.sounds","app:volume" to "appearance.sound_volume")
 private val picture=mapOf("picture:resolution" to "display.resolution","picture:fps" to "display.fps","picture:hdr" to "display.hdr",
  "streaming:frame_pacing" to "streaming.frame_pacing","streaming:match_refresh" to "streaming.match_refresh")
 private val phonePicture=mapOf("picture:avoid_cutout" to "display.avoid_cutout","app:picture_fit" to "display.aspect")
 private val streaming=mapOf("streaming:codec" to "streaming.video_codec","streaming:max_bitrate" to "streaming.max_bitrate",
  "streaming:stream_audio" to "streaming.audio","streaming:audio_channels" to "streaming.audio_channels","streaming:microphone" to "streaming.microphone",
  "streaming:audio" to "streaming.audio_codec","streaming:system_audio_effects" to "streaming.system_audio_effects","streaming:audio_frame" to "streaming.audio_frame",
  "streaming:latency" to "streaming.latency","streaming:fec" to "streaming.fec")
 private val playing=mapOf("app:stats" to "streaming.stats_bar","streaming:stats_overlay" to "streaming.stats_overlay")
 private val phoneInput=mapOf("app:on_screen" to "input.on_screen","app:haptics" to "input.haptics","app:strength" to "input.haptic_strength",
  "app:swap_face_buttons" to "input.swap_face_buttons","app:swap_mouse_buttons" to "streaming.swap_mouse_buttons","app:reverse_scroll" to "streaming.reverse_scroll",
  "app:capture_mouse" to "input.capture_mouse","app:touch_mode" to "input.touch_mode","app:touch_sensitivity" to "input.touch_sensitivity","app:deadzone" to "input.deadzone")
 /** Rows that stay app-drawn (settings inventory, chrome). */
 private val chrome=setOf("streaming:auto_bitrate","app:test_vibration")
 /** Choices the host trims by this device's facts (screen, rates, codecs): their values depend on the device, their default does not. */
 private val byFacts=setOf("display.resolution","display.fps","streaming.video_codec")

 private fun check(form:String,old:List<RowGroup>,keys:Map<String,String>){
  val served=items(form)
  val rows=old.flatMap{it.all}
  assertEquals(form,rows.map{it.key}.toSet()-chrome,keys.keys)
  for(row in rows){
   val key=keys[row.key]?:continue
   val item=served[key];assertNotNull("$form $key",item);item!!
   assertEquals("$form $key scope","device",item.optString("scope"))
   // With no screen known the old row showed its largest size; what a fresh device keeps is the current screen.
   val fresh:Any?=if(key=="display.resolution")ClientSettings(FakePrefs()).registryValues()[key]
    else when(row){is RowSpec.Toggle->row.value;is RowSpec.Pick<*>->row.value;is RowSpec.Slider->row.value;else->null}
   // The language's stored "" is the registry's "system" (ClientRegistry.kt).
   assertEquals("$form $key default",text(fresh).takeUnless{key=="app.language"&&it==""}?:"system",text(item.opt("default")))
   when(row){
    is RowSpec.Pick<*>->if(key !in byFacts)assertEquals("$form $key choices",row.choices.map{text(it.value).takeUnless{v->key=="app.language"&&v==""}?:"system"},options(item).map{text(it.opt("value"))})
    is RowSpec.Slider->{
     val stops=item.optJSONArray("stops")?.let{a->(0 until a.length()).map{a.getJSONObject(it).getInt("value")}}
     if(stops!=null)assertEquals("$form $key stops",row.range.ticks,stops)
     else assertEquals("$form $key range",listOf(row.range.min,row.range.max,row.range.step),listOf(item.getInt("min"),item.getInt("max"),item.getInt("step")))
    }
    else->Unit
   }
  }
 }

 /** App's rows as the phone and TV builders drew them before they were removed (frozen 21 December 2026). */
 private fun oldApp(s:ClientSettings,tv:Boolean)=listOf(RowGroup("app","",GroupIcon.Section("look"),listOfNotNull(
  // The phone has no layout to choose.
  if(!tv)null else RowSpec.Pick("app:library_layout",SettingInfo("",""),ClientSettings.TV_LIBRARY_LAYOUTS,s.libraryLayout){},
  RowSpec.Toggle("app:motion",SettingInfo("",""),s.reducedMotion){},
  RowSpec.Pick("app:language",SettingInfo("",""),AppLanguage.CHOICES,s.language){},
  RowSpec.Toggle("app:sounds",SettingInfo("",""),s.sounds){},
  RowSpec.Slider("app:volume",SettingInfo("",""),s.volume,SliderRange(0,100,5),{}),
 )))
 private fun oldStats(s:ClientSettings)=listOf(playingRows(s),RowGroup("pip","",GroupIcon.Section("display"),listOf(RowSpec.Toggle("app:picture_in_picture",SettingInfo("",""),s.pictureInPicture){})))

 @Test fun every_old_row_is_served_with_the_same_default_choices_and_scope(){
  val s=ClientSettings(FakePrefs())
  check("phone",oldApp(s,false)+phonePictureRows(s,null,ClientSettings.frameRates(null,emptyList()),ClientSettings.frameRate(s.fps,null,emptyList()),null)+
   streamingRows(s,null,"phone")+phoneInputRows(s){}+oldStats(s),app-"app:library_layout"+picture+phonePicture+streaming+phoneInput+playing+mapOf("app:picture_in_picture" to "app.picture_in_picture"))
  val tv=ClientSettings(FakePrefs(),tv=true)
  check("tv",oldApp(tv,true)+pictureRows(tv,null,"TV")+streamingRows(tv,null,"TV")+playingRows(tv),app+picture+streaming+playing)
  // What a fresh device hides is served, behind its switch.
  for(form in listOf("phone","tv"))items(form).let{served->
   assertEquals(form,"streaming.stats_bar",served.getValue("streaming.stats_position").getJSONObject("visible_if").getString("key"))
   assertEquals(form,"streaming.bitrate",served.getValue("streaming.bitrate").getJSONObject("visible_if").getString("key"))
   assertEquals(form,ClientSettings.FIXED_BITRATES,served.getValue("streaming.bitrate").getJSONArray("stops").let{a->(0 until a.length()).map{a.getJSONObject(it).getInt("value")}})
  }
 }

 /** The values the stream path and the overlay still read from ClientSettings are the served ones. */
 @Test fun the_choices_are_the_registrys(){
  for(form in listOf("phone","tv")){
   val served=items(form)
   fun choices(key:String)=options(served.getValue(key)).map{Choice(it.getString("value"),it.getString("label"))}
   fun values(key:String)=choices(key).map{it.value}
   assertEquals(form,values("streaming.fec"),ClientSettings.FEC_MODES.map{it.value})
   // Chroma is served only to a decoder that reports 4:4:4, which the bundled pages' default facts do not.
   assertFalse(form,"streaming.chroma" in served)
   assertEquals(form,values("streaming.audio_frame"),ClientSettings.AUDIO_FRAMES.map{it.value})
   assertEquals(form,values("streaming.max_bitrate"),ClientSettings.MAX_BITRATES.map{"${it.value}"})
   assertEquals(form,values("streaming.audio_codec"),ClientSettings.AUDIO_CODECS.map{it.value})
   assertEquals(form,values("streaming.audio_channels"),ClientSettings.AUDIO_LAYOUTS.map{it.value})
   assertEquals(form,values("streaming.latency"),ClientSettings.LATENCIES.map{it.value})
   assertEquals(form,values("streaming.match_refresh"),ClientSettings.MATCH_REFRESH.map{it.value})
   assertEquals(form,values("streaming.frame_pacing"),ClientSettings.FRAME_PACINGS.map{it.value})
   assertEquals(form,ClientSettings.CODECS.map{it.value},values("streaming.video_codec"))
   val fresh=ClientSettings(FakePrefs(),tv=form=="tv")
   assertEquals(form,text(fresh.audioChannels),text(served.getValue("streaming.audio_channels").opt("default")))
   assertEquals(form,text(fresh.maxBitrateMbps),text(served.getValue("streaming.max_bitrate").opt("default")))
   assertEquals(form,text(fresh.matchRefreshMode),text(served.getValue("streaming.match_refresh").opt("default")))
  }
  items("phone").let{served->
   assertEquals(ClientSettings.TOUCH_MODES.map{it.value},options(served.getValue("input.touch_mode")).map{it.getString("value")})
   served.getValue("input.touch_sensitivity").let{assertEquals(ClientSettings.TOUCH_SENSITIVITY,SliderRange(it.getInt("min"),it.getInt("max"),it.getInt("step")))}
  }
  // The settings MyGS decides are not served.
  for(form in listOf("phone","tv"))for(key in listOf("video_transport","fec_scheme","loss_recovery","frame_cap","packet_size","late_window","early_loss","audio_fec","pacing","game_mode","decoder_operating_rate","refresh_reduction","drift_guard","ten_bit_sdr","video_decoder"))
   assertFalse(key,"streaming.$key" in items(form))
  // Stereo Opus by default; surround and Dolby are asked for only once chosen.
  ClientSettings(FakePrefs()).let{s->
   StreamSetup.preferences(s).let{assertEquals(2,it.audioChannels);assertFalse(it.dolby)}
   s.changeAudioChannels("7.1");s.changeAudioCodec("dolby")
   StreamSetup.preferences(s).let{assertEquals(8,it.audioChannels);assertTrue(it.dolby);assertEquals("opus",it.audioCodec)}
   s.changeAudioChannels("5.1");assertEquals(6,StreamSetup.preferences(s).audioChannels)
  }
  // Every latency choice is one the receiver knows; an unknown one would fall back to Balanced unnoticed.
  assertEquals(ClientSettings.LATENCIES.map{it.value},ClientSettings.LATENCIES.map{LatencyProfile.parse(it.value).id})
  assertFalse(ClientSettings.RESOLUTIONS.any{it.label=="Automatic"}||ClientSettings.FRAME_RATES.any{it.label=="Automatic"})
 }
}
