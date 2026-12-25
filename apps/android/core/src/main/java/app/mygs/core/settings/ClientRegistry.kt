package app.mygs.core.settings

import app.mygs.core.virtual.OnScreen
import app.mygs.receiver.DecodeSupport
import app.mygs.receiver.HapticMode
import org.json.JSONArray
import org.json.JSONObject

// This device's Settings values as the registry names and keeps them (core/src/settings_registry.rs, its
// `Android tv_settings <pref>` stores), for the host's served Settings pages (host-described UI stage 1). The prefs keep
// their names and stored forms; only these two functions translate.

/** Every value this device keeps for a registry key, in registry form; a value that does not fit is served as the default by the host. */
fun ClientSettings.registryValues():Map<String,Any?> = mapOf(
 "app.language" to (language.ifEmpty{"system"}),
 "appearance.reduced_motion" to reducedMotion,
 "appearance.library_layout" to libraryLayout,
 "appearance.sounds" to sounds,
 "appearance.sound_volume" to volume,
 "updates.check_host" to checkHostUpdates,
 // The current screen is height 0 ("current"); a 16:9 size its height; the game's own size ("auto") is no Settings value.
 "display.resolution" to (exactResolution?.takeIf{it!=FOLLOW_GAME_VALUE}?:HostGameValues.toRegistry("resolution",resolution,0)),
 // 0 is "not set"; Display refresh (-1) is an offered choice on the phone and TV forms.
 "display.fps" to fps.takeIf{it!=0},
 "display.hdr" to hdr,
 "display.aspect" to pictureFit,
 "streaming.video_codec" to codec,
 "streaming.bitrate" to bitrateMbps,
 "streaming.max_bitrate" to maxBitrateMbps,
 "streaming.audio_codec" to audioCodec,
 "streaming.audio_channels" to audioChannels,
 "streaming.system_audio_effects" to systemAudioEffects,
 "streaming.microphone" to microphone,
 "streaming.audio" to streamAudio,
 "streaming.audio_frame" to audioFrame,
 "streaming.latency" to latency,
 // An old boolean pref is already read as "on" or "off".
 "streaming.fec" to fecMode,
 "streaming.stats_overlay" to statsOverlay,
 "streaming.frame_pacing" to framePacing,
 "streaming.match_refresh" to matchRefreshMode,
 "streaming.chroma" to chroma,
 "input.swap_face_buttons" to swapFaceButtons,
 "streaming.swap_mouse_buttons" to swapMouseButtons,
 "streaming.reverse_scroll" to reverseScroll,
 "input.xbox_usb_driver" to xboxUsbDriver,
 "input.touch_mode" to touchMode,
 "input.touch_sensitivity" to touchSensitivity,
 "input.deadzone" to deadzone,
 "input.capture_mouse" to captureMouse,
 "streaming.stats_bar" to stats,
 "streaming.stats_position" to barPosition,
 "input.on_screen" to onScreen.name.lowercase(),
 "input.haptics" to haptics.name.lowercase(),
 "input.haptic_strength" to strength,
 "display.avoid_cutout" to avoidCutout,
 "app.picture_in_picture" to pictureInPicture,
)

/** [registryValues] as the JSON object the host reads (`deviceValues`). */
fun ClientSettings.deviceValuesJson()=JSONObject().apply{registryValues().forEach{(k,v)->put(k,v?:JSONObject.NULL)}}

private const val FOLLOW_GAME_VALUE="auto"

/**
 * Keeps a checked registry value in this device's pref, as the old rows did; false for a key this device does not keep
 * or a value its setter does not take. A value may arrive as the option's JSON text ("60", "false") from a cached page.
 */
fun ClientSettings.applyRegistry(key:String,value:Any?):Boolean {
 fun int()=when(value){is Number->value.toInt();is String->value.toIntOrNull();else->null}
 fun bool()=when(value){is Boolean->value;"true"->true;"false"->false;else->null}
 fun text()=(value as? String)?.takeUnless{it=="null"}
 fun <T> set(v:T?,change:(T)->Unit)=v?.let{change(it);true}?:false
 return when(key){
  "app.language"->set(text()?.let{if(it=="system")AppLanguage.SYSTEM else it}){changeLanguage(it)}
  "appearance.reduced_motion"->set(bool(),::changeReducedMotion)
  "appearance.library_layout"->set(text(),::changeLibraryLayout)
  "appearance.sounds"->set(bool(),::changeSounds)
  "appearance.sound_volume"->set(int(),::changeVolume)
  "updates.check_host"->set(bool(),::changeCheckHostUpdates)
  "display.resolution"->set(text()?.let{HostGameValues.fromRegistry("resolution",it)}){when(it){is Int->changeResolution(it);is String->changeExactResolution(it)}}
  "display.fps"->set(int(),::changeFps)
  "display.hdr"->set(bool(),::changeHdr)
  "display.aspect"->set(text(),::changePictureFit)
  "streaming.video_codec"->set(text(),::changeCodec)
  "streaming.bitrate"->set(int(),::changeBitrateMbps)
  "streaming.max_bitrate"->set(int(),::changeMaxBitrate)
  "streaming.audio_codec"->set(text(),::changeAudioCodec)
  "streaming.audio_channels"->set(text(),::changeAudioChannels)
  "streaming.system_audio_effects"->set(bool(),::changeSystemAudioEffects)
  "streaming.microphone"->set(bool(),::changeMicrophone)
  "streaming.audio"->set(bool(),::changeStreamAudio)
  "streaming.audio_frame"->set(text(),::changeAudioFrame)
  "streaming.latency"->set(text(),::changeLatency)
  "streaming.fec"->set(text(),::changeFec)
  "streaming.stats_overlay"->set(bool(),::changeStatsOverlay)
  "streaming.frame_pacing"->set(text(),::changeFramePacing)
  "streaming.match_refresh"->set(text(),::changeMatchRefresh)
  "streaming.chroma"->set(text(),::changeChroma)
  "input.swap_face_buttons"->set(bool(),::changeSwapFaceButtons)
  "streaming.swap_mouse_buttons"->set(bool(),::changeSwapMouseButtons)
  "streaming.reverse_scroll"->set(bool(),::changeReverseScroll)
  "input.xbox_usb_driver"->set(text(),::changeXboxUsbDriver)
  "input.touch_mode"->set(text(),::changeTouchMode)
  "input.touch_sensitivity"->set(int(),::changeTouchSensitivity)
  "input.deadzone"->set(int(),::changeDeadzone)
  "input.capture_mouse"->set(bool(),::changeCaptureMouse)
  "streaming.stats_bar"->set(bool(),::changeStats)
  "streaming.stats_position"->set(text(),::changeBarPosition)
  "input.on_screen"->set(text()?.let{v->OnScreen.entries.firstOrNull{it.name.lowercase()==v}},::changeOnScreen)
  "input.haptics"->set(text()?.let{v->HapticMode.entries.firstOrNull{it.name.lowercase()==v}},::changeHaptics)
  "input.haptic_strength"->set(int(),::changeStrength)
  "display.avoid_cutout"->set(bool(),::changeAvoidCutout)
  "app.picture_in_picture"->set(bool(),::changePictureInPicture)
  else->false
 }
}

/** Puts [key]'s value of now back when run, also one the registry has no word for: the game's own size, an unset rate. */
fun ClientSettings.undo(key:String):()->Unit = when(key){
 "display.resolution"->(if(followGame)FOLLOW_GAME_VALUE else exactResolution).let{size->val height=resolution;{if(size!=null)changeExactResolution(size) else changeResolution(height)}}
 "display.fps"->{val rate=fps;{changeFps(rate)}}
 else->{val value=registryValues()[key];{applyRegistry(key,value)}}
}

/** What the host trims choices by (`DeviceFacts`): this device's decoder, screen and rates, and whether it is MyGS Launcher. */
fun deviceFacts(support:DecodeSupport?,refreshRates:List<Int>,launcher:Boolean,lastCodec:String?)=JSONObject().apply{
 support?.let{s->
  if(s.maxFps>0)put("max_fps",s.maxFps)
  screenSize(s)?.let{(w,h)->put("screen",JSONArray(listOf(w,h)))}
  put("codecs",JSONArray(s.codecs))
  put("chroma444",s.chroma444)
  put("hdr",s.hdr)
  s.hdrUnavailable?.let{put("hdr_unavailable",it)}
 }
 put("refresh_rates",JSONArray(refreshRates))
 put("launcher",launcher)
 lastCodec?.let{put("last_codec",it)}
}
