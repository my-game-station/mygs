package app.mygs.core.settings

import android.content.Context
import android.content.SharedPreferences
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.mygs.core.library.Game
import app.mygs.core.library.Title
import app.mygs.core.library.choosePlaysFirst
import app.mygs.core.library.copyKey
import app.mygs.core.stream.*
import app.mygs.core.virtual.OnScreen
import app.mygs.receiver.HapticMode
import org.json.JSONArray

private const val PLAY_FIRST_PREF="play_first_v1"
private const val MAX_PLAY_FIRST=256

/** One choice of a stepper: its saved value and its label. */
data class Choice<T>(val value:T,val label:String)

/**
 * This device's settings (TV or phone), saved at once in private preferences ("tv_settings"). An unset one
 * reads its default from [RegistryDefaults], generated from the registry.
 * Picture choices are caps and wishes: the host and the decoder decide what is possible.
 */
class ClientSettings(private val prefs:SharedPreferences,private val tv:Boolean=false) {
 constructor(context:Context,tv:Boolean=false):this(context.getSharedPreferences("tv_settings",Context.MODE_PRIVATE),tv)

 /** Copy keys in most recently chosen order, local to this device. */
 var playFirst by mutableStateOf(readPlayFirst());private set

 private fun readPlayFirst():List<String> = runCatching{
  val json=JSONArray(prefs.getString(PLAY_FIRST_PREF,null)?:return emptyList())
  (0 until minOf(json.length(),MAX_PLAY_FIRST)).mapNotNull{(json.opt(it) as? String)?.takeIf(String::isNotEmpty)}.distinct()
 }.getOrDefault(emptyList())

 fun rememberVariant(title:Title,game:Game)=savePlayFirst(choosePlaysFirst(playFirst,title,game).take(MAX_PLAY_FIRST))

 /** Call with a complete library so a copy missing during startup or an outage keeps its preference. */
 internal fun prunePlayFirst(titles:List<Title>){
  if(playFirst.isEmpty())return
  val singles=titles.mapNotNull{it.copies.singleOrNull()?.copyKey}.toSet()
  savePlayFirst(playFirst.filterNot{it in singles})
 }

 private fun savePlayFirst(keys:List<String>){
  if(keys==playFirst)return
  prefs.edit().putString(PLAY_FIRST_PREF,JSONArray(keys).toString()).apply()
  playFirst=keys
 }

 private var savedResolution by mutableStateOf(prefs.all["resolution"])
 /** Legacy height cap; 0 follows the screen. */
 val resolution get()=(savedResolution as? Int)?:parseResolution(exactResolution)?.second?:0
 val exactResolution get()=(savedResolution as? String)?.takeIf{parseResolution(it)!=null}
 /** The game's own Resolution is Follow the game ([FOLLOW_GAME]); a stream starts at the screen's size ([resolution] 0). */
 val followGame get()=savedResolution==FOLLOW_GAME
 /** 0 is unset: the phone follows the screen as [DISPLAY_REFRESH] does, the TV 60; [DISPLAY_REFRESH] follows the screen; any other 30 to 240 is a typed rate. */
 var fps by mutableStateOf(prefs.getInt("fps",0));private set
 var codec by mutableStateOf(prefs.getString("codec",null)?:RegistryDefaults.CODEC);private set
 /** 0 is Automatic; otherwise one of [FIXED_BITRATES] (an older build may have saved a value between two). */
 var bitrateMbps by mutableStateOf(prefs.getInt("bitrate_mbps",RegistryDefaults.BITRATE_MBPS));private set
 /** `streaming.max_bitrate`: the most Mbps Automatic bitrate may use on this device, one of [MAX_BITRATES]; 0 leaves it to the host. A fixed bitrate ignores it. */
 var maxBitrateMbps by mutableStateOf(prefs.getInt("max_bitrate_mbps",RegistryDefaults.MAX_BITRATE_MBPS).takeIf{v->MAX_BITRATES.any{it.value==v}}?:RegistryDefaults.MAX_BITRATE_MBPS);private set
 /** The phone streams the screen's size less its camera cutout. */
 var avoidCutout by mutableStateOf(prefs.getBoolean("avoid_cutout",false));private set
 var hdr by mutableStateOf(prefs.getBoolean("hdr",RegistryDefaults.HDR));private set
 var checkHostUpdates by mutableStateOf(prefs.getBoolean("updates.check_host",RegistryDefaults.CHECK_HOST_UPDATES));private set
 var sounds by mutableStateOf(prefs.getBoolean("sounds",RegistryDefaults.SOUNDS));private set
 var volume by mutableStateOf(prefs.getInt("volume",RegistryDefaults.VOLUME));private set
 var reducedMotion by mutableStateOf(prefs.getBoolean("reduced_motion",RegistryDefaults.REDUCED_MOTION));private set
 /** The app's language: "" follows the device, else one of [AppLanguage.CHOICES]. */
 var language by mutableStateOf(prefs.getString("language",null)?.takeIf{v->AppLanguage.CHOICES.any{it.value==v}}?:AppLanguage.SYSTEM);private set
 var stats by mutableStateOf(prefs.getBoolean("stats",RegistryDefaults.STATS_OVERLAY));private set
 /** Where the performance bar sits ([BarPosition.id]); [stats] shows it. */
 var barPosition by mutableStateOf(prefs.getString("stats_position",null)?:BarPosition.TOP_CENTRE.id);private set
 /** "opus", "pcm" or "dolby" (AC3 or E-AC3 passed through to an HDMI ARC sound bar; Opus where that does not apply). */
 var audioCodec by mutableStateOf(prefs.getString("audio_codec",null)?:RegistryDefaults.AUDIO_CODEC);private set
 /** "stereo", "5.1" or "7.1": asked only of a sound output that plays it. */
 var audioChannels by mutableStateOf(prefs.getString("audio_channels",null)?:RegistryDefaults.AUDIO_CHANNELS);private set
 /** "low", "balanced" or "quality": the size of this device's audio cushion. Unset is low. */
 var latency by mutableStateOf(prefs.getString("latency",null)?:RegistryDefaults.LATENCY);private set
 /** The late packet window follows Latency (`settings_registry::late_window_ms`): no setting of its own. */
 val lateWindowMs get()=lateWindowMs(latency)
 var fecMode by mutableStateOf(readFecMode(prefs));private set
 val fec get()=fecMode!="off"
 // TV input is fixed, including in views of older per-game settings.
 /** Lock a USB or Bluetooth mouse to the stream for raw, unbounded motion (Android 8 and later). */
 var captureMouse by mutableStateOf(tv||prefs.getBoolean("capture_mouse",true));private set
 /** TV uses the Xbox USB driver automatically for wired pads Android does not recognise. */
 var xboxUsbDriver by mutableStateOf(if(tv)"auto" else prefs.getString("xbox_usb_driver",null)?:RegistryDefaults.XBOX_USB_DRIVER);private set
 /** The phone's Picture in picture: on Home the stream keeps playing in a small window with input blocked. */
 var pictureInPicture by mutableStateOf(prefs.getBoolean("picture_in_picture",false));private set
 var statsOverlay by mutableStateOf(prefs.getBoolean("stats_overlay",RegistryDefaults.STATS_OVERLAY));private set
 /** "auto" paces the picture to one frame per screen refresh; "off" shows the newest frame at once. */
 var framePacing by mutableStateOf(prefs.getString("frame_pacing",null)?:RegistryDefaults.FRAME_PACING);private set
 /** Match refresh rate (streaming.match_refresh): "off" only hints the rate, "match" never lowers the screen's rate, "lower" may. */
 var matchRefreshMode by mutableStateOf(readMatchRefresh(prefs));private set
 val matchRefresh get()=matchRefreshMode!="off"
 val refreshReduction get()=matchRefreshMode=="lower"
 /** The stream values host [id] kept for this device before 0.32 were cleared ([app.mygs.core.stream.DeviceStream.forget]). */
 fun hostValuesCleared(id:String)=prefs.getBoolean("host_values_cleared_$id",false)
 fun noteHostValuesCleared(id:String)=prefs.edit().putBoolean("host_values_cleared_$id",true).apply()
 /** The codec the last stream played while Video codec was Automatic; null before one did. */
 // Read from the store each time: on the phone the playing game's view writes it and Settings' own object reads it.
 val lastCodec get()=prefs.getString("last_codec",null)
 /** Plays through a normal-latency audio track with an effect session, so the system equalizer or Dolby applies. */
 var systemAudioEffects by mutableStateOf(prefs.getBoolean("system_audio_effects",RegistryDefaults.SYSTEM_AUDIO_EFFECTS));private set
 /** "420", or "444" asked of a host only where a decoder here reports 4:4:4. */
 var chroma by mutableStateOf(prefs.getString("chroma",null)?.takeIf{v->CHROMAS.any{it.value==v}}?:RegistryDefaults.CHROMA);private set
 /** Stream audio (streaming.audio): off asks the host for no sound. */
 var streamAudio by mutableStateOf(prefs.getBoolean("stream_audio",RegistryDefaults.STREAM_AUDIO));private set
 /** Audio packet length in ms, "5" or "10". */
 var audioFrame by mutableStateOf(prefs.getString("audio_frame",null)?.takeIf{v->AUDIO_FRAMES.any{it.value==v}}?:RegistryDefaults.AUDIO_FRAME);private set
 /** Library layout, the TV's: "shelf" (default) or "grid". The phone has none: Grid upright, Shelf sideways. */
 /** MyGS Launcher's Home choices. */
 val launcher=LauncherSettings(prefs)
 var libraryLayout by mutableStateOf(prefs.getString("library_layout",null)?.takeIf{v->TV_LIBRARY_LAYOUTS.any{it.value==v}}?:"shelf");private set
 // The phone's own choices; the TV never reads or writes them. A stored value this build does not know reads as the default.
 /** The on-screen controller: Auto shows it while no physical controller is connected. */
 var onScreen by mutableStateOf(prefs.getString("on_screen",null)?.let{v->OnScreen.entries.firstOrNull{it.name.lowercase()==v}}?:OnScreen.AUTO);private set
 /** Where a game's rumble plays. */
 var haptics by mutableStateOf(prefs.getString("haptics",null)?.let{v->HapticMode.entries.firstOrNull{it.name.lowercase()==v}}?:HapticMode.BOTH);private set
 /** Vibration strength 1..3 (Light, Medium, Strong); [hapticGain] turns it into a gain. */
 var strength by mutableStateOf(prefs.getInt("haptic_strength",2).takeIf{it in 1..3}?:2);private set
 /** Swap face buttons (input.swap_face_buttons): A with B and X with Y on the attached controllers; the TV and the phone. */
 var swapFaceButtons by mutableStateOf(!tv&&prefs.getBoolean("swap_face_buttons",prefs.getBoolean("flip_ab",RegistryDefaults.SWAP_FACE_BUTTONS)));private set
 /** Swap mouse buttons (streaming.swap_mouse_buttons): left with right. */
 var swapMouseButtons by mutableStateOf(!tv&&prefs.getBoolean("swap_mouse_buttons",RegistryDefaults.SWAP_MOUSE_BUTTONS));private set
 /** Reverse scroll (streaming.reverse_scroll): the wheel's sign flipped. */
 var reverseScroll by mutableStateOf(!tv&&prefs.getBoolean("reverse_scroll",RegistryDefaults.REVERSE_SCROLL));private set
 /** Touch mode (input.touch_mode): "trackpad", or "direct" for the absolute pointer of a host that lists `input-v2`; the phone. */
 var touchMode by mutableStateOf(prefs.getString("touch_mode",null)?.takeIf{v->TOUCH_MODES.any{it.value==v}}?:RegistryDefaults.TOUCH_MODE);private set
 /** Touch sensitivity (input.touch_sensitivity) in percent: the trackpad's pointer and scroll gain. */
 var touchSensitivity by mutableStateOf(prefs.getInt("touch_sensitivity",RegistryDefaults.TOUCH_SENSITIVITY).takeIf(::validTouchSensitivity)?:RegistryDefaults.TOUCH_SENSITIVITY);private set
 /** Microphone (streaming.microphone): this device's microphone goes to the game on a host that allows it. */
 var microphone by mutableStateOf(prefs.getBoolean("microphone",RegistryDefaults.MICROPHONE));private set
 /** Stick deadzone in percent, 0..30 in steps of 5. */
 var deadzone by mutableStateOf(prefs.getInt("deadzone",5).takeIf(::validDeadzone)?:5);private set
 /** How the stream fills the screen: "fit", "fill" or "stretch". */
 var pictureFit by mutableStateOf(prefs.getString("picture_fit",null)?.takeIf{v->PICTURE_FITS.any{it.value==v}}?:RegistryDefaults.PICTURE_FIT);private set
 // Show game on host and Play sound on host were TV settings once: the host's own setting decides.
 init{
  if(prefs.contains("show_on_host")||prefs.contains("host_audio"))prefs.edit().remove("show_on_host").remove("host_audio").apply()
  if(prefs.contains("motion_source"))prefs.edit().remove("motion_source").apply()
  // Once: the two refresh switches become Match refresh rate's one choice. A run without the old keys changes nothing.
  if(prefs.contains("match_refresh")||prefs.contains("refresh_reduction"))prefs.edit().putString("match_refresh_mode",matchRefreshMode).remove("match_refresh").remove("refresh_reduction").apply()
  // Once: the phone's Flip A/B becomes Swap face buttons (input.swap_face_buttons), which also swaps X and Y.
  if(prefs.contains("flip_ab"))prefs.edit().putBoolean("swap_face_buttons",prefs.getBoolean("swap_face_buttons",prefs.getBoolean("flip_ab",false))).remove("flip_ab").apply()
 }

 fun changeResolution(v:Int){savedResolution=v;prefs.edit().putInt("resolution",v).apply()}
 fun changeExactResolution(mode:String){
  if(mode!=FOLLOW_GAME&&parseResolution(mode)==null)return
  savedResolution=mode
  prefs.edit().putString("resolution",mode).apply()
 }
 fun saveLive(values:Map<String,Any?>){
  val mode=(values["display.resolution"] as? String)?.takeIf{it==FOLLOW_GAME||it=="current"||parseResolution(it)!=null}
  val rate=(values["display.fps"] as? Number)?.toInt()?.takeIf{it in 30..240}
  if(mode==null&&rate==null)return
  val edit=prefs.edit()
  // The current screen is kept as the height 0, as the host's "current" is read ([HostGameValues.fromRegistry]).
  mode?.let{if(it=="current")edit.putInt("resolution",0) else edit.putString("resolution",it)}
  rate?.let{edit.putInt("fps",it)}
  edit.apply()
  mode?.let{savedResolution=if(it=="current")0 else it}
  rate?.let{fps=it}
 }
 fun changeFps(v:Int){if(v!=0&&v!=DISPLAY_REFRESH&&!validFps(v))return;fps=v;prefs.edit().putInt("fps",v).apply()}
 fun changeAvoidCutout(v:Boolean){avoidCutout=v;prefs.edit().putBoolean("avoid_cutout",v).apply()}
 fun changeCodec(v:String){codec=v;prefs.edit().putString("codec",v).apply()}
 fun changeBitrateMbps(v:Int){bitrateMbps=v;prefs.edit().putInt("bitrate_mbps",v).apply()}
 /** The Automatic bitrate switch: off starts at the desktop's 20 Mbps. */
 fun changeAutoBitrate(on:Boolean)=changeBitrateMbps(if(on)0 else FIXED_BITRATE)
 fun changeMaxBitrate(v:Int){if(MAX_BITRATES.none{it.value==v})return;maxBitrateMbps=v;prefs.edit().putInt("max_bitrate_mbps",v).apply()}
 fun changeHdr(v:Boolean){hdr=v;prefs.edit().putBoolean("hdr",v).apply()}
 fun changeCheckHostUpdates(v:Boolean){checkHostUpdates=v;prefs.edit().putBoolean("updates.check_host",v).apply()}
 fun changeSounds(v:Boolean){sounds=v;prefs.edit().putBoolean("sounds",v).apply()}
 fun changeVolume(v:Int){volume=v;prefs.edit().putInt("volume",v).apply()}
 fun changeReducedMotion(v:Boolean){reducedMotion=v;prefs.edit().putBoolean("reduced_motion",v).apply()}
 fun changeStats(v:Boolean){stats=v;prefs.edit().putBoolean("stats",v).apply()}
 /** One of [BarPosition.CHOICES]: Off hides the bar and keeps its place. */
 fun changeBar(choice:String){if(choice!=BarPosition.OFF)changeBarPosition(choice);changeStats(choice!=BarPosition.OFF)}
 fun changeLanguage(v:String){if(AppLanguage.CHOICES.none{it.value==v})return;language=v;prefs.edit().putString("language",v).apply()}
 fun changeBarPosition(id:String){barPosition=id;prefs.edit().putString("stats_position",id).apply()}
 fun changeAudioCodec(v:String){audioCodec=v;prefs.edit().putString("audio_codec",v).apply()}
 fun changeAudioChannels(v:String){audioChannels=v;prefs.edit().putString("audio_channels",v).apply()}
 fun changeLatency(v:String){latency=v;prefs.edit().putString("latency",v).apply()}
 fun changeFec(v:String){if(FEC_MODES.none{it.value==v})return;fecMode=v;prefs.edit().putString("fec",v).apply()}
 fun changeCaptureMouse(v:Boolean){if(tv)return;captureMouse=v;prefs.edit().putBoolean("capture_mouse",v).apply()}
 fun changeXboxUsbDriver(v:String){if(tv)return;xboxUsbDriver=v;prefs.edit().putString("xbox_usb_driver",v).apply()}
 fun changePictureInPicture(v:Boolean){pictureInPicture=v;prefs.edit().putBoolean("picture_in_picture",v).apply()}
 fun changeStatsOverlay(v:Boolean){statsOverlay=v;prefs.edit().putBoolean("stats_overlay",v).apply()}
 fun changeMatchRefresh(v:String){if(MATCH_REFRESH.none{it.value==v})return;matchRefreshMode=v;prefs.edit().putString("match_refresh_mode",v).apply()}
 /** A stream on Automatic played [codec]: Video codec's Auto names it. */
 fun noteCodec(codec:String){if(codec==lastCodec||CODECS.none{it.value==codec&&codec!="auto"})return;prefs.edit().putString("last_codec",codec).apply()}
 fun changeFramePacing(v:String){framePacing=v;prefs.edit().putString("frame_pacing",v).apply()}
 fun changeSystemAudioEffects(v:Boolean){systemAudioEffects=v;prefs.edit().putBoolean("system_audio_effects",v).apply()}
 fun changeChroma(v:String){if(CHROMAS.none{it.value==v})return;chroma=v;prefs.edit().putString("chroma",v).apply()}
 fun changeStreamAudio(v:Boolean){streamAudio=v;prefs.edit().putBoolean("stream_audio",v).apply()}
 fun changeAudioFrame(v:String){if(AUDIO_FRAMES.none{it.value==v})return;audioFrame=v;prefs.edit().putString("audio_frame",v).apply()}
 /** An id this device does not offer is ignored. */
 fun changeLibraryLayout(v:String){if(TV_LIBRARY_LAYOUTS.none{it.value==v})return;libraryLayout=v;prefs.edit().putString("library_layout",v).apply()}

 fun changeOnScreen(v:OnScreen){onScreen=v;prefs.edit().putString("on_screen",v.name.lowercase()).apply()}
 fun changeHaptics(v:HapticMode){haptics=v;prefs.edit().putString("haptics",v.name.lowercase()).apply()}
 fun changeStrength(v:Int){if(v !in 1..3)return;strength=v;prefs.edit().putInt("haptic_strength",v).apply()}
 fun changeSwapFaceButtons(v:Boolean){if(tv)return;swapFaceButtons=v;prefs.edit().putBoolean("swap_face_buttons",v).apply()}
 fun changeSwapMouseButtons(v:Boolean){if(tv)return;swapMouseButtons=v;prefs.edit().putBoolean("swap_mouse_buttons",v).apply()}
 fun changeReverseScroll(v:Boolean){if(tv)return;reverseScroll=v;prefs.edit().putBoolean("reverse_scroll",v).apply()}
 fun changeTouchMode(v:String){if(TOUCH_MODES.none{it.value==v})return;touchMode=v;prefs.edit().putString("touch_mode",v).apply()}
 fun changeTouchSensitivity(v:Int){if(!validTouchSensitivity(v))return;touchSensitivity=v;prefs.edit().putInt("touch_sensitivity",v).apply()}
 fun changeMicrophone(v:Boolean){microphone=v;prefs.edit().putBoolean("microphone",v).apply()}
 fun changeDeadzone(v:Int){if(!validDeadzone(v))return;deadzone=v;prefs.edit().putInt("deadzone",v).apply()}
 fun changePictureFit(v:String){if(PICTURE_FITS.none{it.value==v})return;pictureFit=v;prefs.edit().putString("picture_fit",v).apply()}

 companion object {
  val ON_SCREEN=listOf(Choice(OnScreen.AUTO,"Auto"),Choice(OnScreen.ON,"On"),Choice(OnScreen.OFF,"Off"),Choice(OnScreen.BOTH,"With controller"))
  val HAPTICS=listOf(Choice(HapticMode.OFF,"Off"),Choice(HapticMode.CONTROLLER,"Controller"),Choice(HapticMode.PHONE,"Phone"),Choice(HapticMode.BOTH,"Both"))
  val STRENGTHS=listOf(Choice(1,"Light"),Choice(2,"Medium"),Choice(3,"Strong"))
  /** The gain of a vibration strength: Light 0.45, Medium 0.70, Strong 1.0; anything else is Medium. */
  fun hapticGain(strength:Int)=when(strength){1->0.45f;3->1.0f;else->0.70f}
  val DEADZONE=SliderRange(0,30,5)
  val TOUCH_MODES=listOf(Choice("trackpad","Trackpad"),Choice("direct","Direct touch"))
  val TOUCH_SENSITIVITY=SliderRange(50,300,25)
  private fun validTouchSensitivity(v:Int)=v in 50..300&&v%25==0
  private fun validDeadzone(v:Int)=v in 0..30&&v%5==0
  val PICTURE_FITS=listOf(Choice("fit","Fit"),Choice("fill","Fill"),Choice("stretch","Stretch"))
  /** The registry's display.resolution sizes, by height. */
  val RESOLUTIONS=listOf(720,1080,1440,2160).map{Choice(it,"${it*16/9} × $it")}
  const val CURRENT_SCREEN=" (current screen)"
  val FRAME_RATES=listOf(30,60,120).map{Choice(it,"$it")}
  /** Frame rate "Display refresh": the screen's own rate when the stream starts. */
  const val DISPLAY_REFRESH=-1
  val DISPLAY_REFRESH_CHOICE=Choice(DISPLAY_REFRESH,"Display refresh")
  /** The phone's rates: 30 and 60 always, the others when its screen has a mode at that rate. */
  private val PHONE_FRAME_RATES=listOf(30,50,60,75,90,100,120,144,165,240)
  fun validFps(v:Int)=v in 30..240
  /** [screen] (in either orientation) less a [cut] of pixels on its long side, kept even: the stream size that clears a camera cutout. */
  fun withoutCutout(screen:Pair<Int,Int>,cut:Int):Pair<Int,Int>?{
   val long=maxOf(screen.first,screen.second);val short=minOf(screen.first,screen.second)
   val w=(long-cut.coerceAtLeast(0))/2*2
   return (w to short/2*2).takeIf{w in 64..8192&&it.second in 64..8192}
  }
  /** The rate Display refresh asks for: [hz] rounded and held to [maxFps]; unknown is 60. */
  fun displayRate(hz:Float?,maxFps:Int?)=hz?.let{Math.round(it)}?.let{r->maxFps?.let{minOf(r,it)}?:r}?.takeIf(::validFps)?:RegistryDefaults.FPS
  /** The rates a list choice could save before typed rates: such a value not offered falls back as it always did. */
  private val LISTED=listOf(30,60,90,120)
  /** A typed rate is kept while the decoder reaches it. */
  private fun typed(saved:Int,maxFps:Int?)=saved.takeIf{validFps(it)&&it !in LISTED&&maxFps!=null&&it<=maxFps}
  /** What a stream asks for: Display refresh becomes the screen's [hz]; [refresh] null is the TV's list. */
  fun streamRate(saved:Int,maxFps:Int?,refresh:List<Float>?,hz:Float?)=phoneDefault(saved,refresh).let{rate->when{
   rate==DISPLAY_REFRESH->displayRate(hz,maxFps)
   refresh==null->frameRate(rate,maxFps)
   else->frameRate(rate,maxFps,refresh)
  }}
  /** An unset phone rate follows the screen: a 60 fps stream on a 120 Hz screen waits up to a refresh for every frame. */
  private fun phoneDefault(saved:Int,refresh:List<Float>?)=if(saved==0&&refresh!=null)DISPLAY_REFRESH else saved
  /** The sizes offered: none taller than the screen ([screen] is its height; null is unknown). */
  fun resolutions(screen:Int?)=RESOLUTIONS.filter{screen==null||it.value<=screen}.ifEmpty{RESOLUTIONS.take(1)}
  /** The size in effect: the saved one when the screen can show it, else the screen's. */
  fun resolution(saved:Int,screen:Int?)=resolutions(screen).let{c->(c.firstOrNull{it.value==saved}?:c.last()).value}
  /**
   * Settings' Resolution choices for a [screen] of width and height: the sizes under it, then the screen's own size,
   * marked [CURRENT_SCREEN] and kept as 0 (this device's screen). Unknown, it is the sizes alone.
   */
  fun resolutionChoices(screen:Pair<Int,Int>?)=if(screen==null)RESOLUTIONS
   else RESOLUTIONS.filter{it.value<screen.second}+Choice(0,"${screen.first} × ${screen.second}$CURRENT_SCREEN")
  /** The choice in effect: the saved height when offered, else the screen's own (the default). */
  fun resolutionChoice(saved:Int,screen:Pair<Int,Int>?)=resolutionChoices(screen).let{c->(c.firstOrNull{it.value==saved}?:c.last()).value}
  /** 120 only when this device decodes and shows it. */
  fun frameRates(maxFps:Int?)=FRAME_RATES.filter{it.value<=60||(maxFps?:0)>=120}
  /** The frame rate in effect: the saved one when offered or typed and reached, Display refresh as it is, else 60. */
  fun frameRate(saved:Int,maxFps:Int?)=if(saved==DISPLAY_REFRESH)saved
   else frameRates(maxFps).firstOrNull{it.value==saved}?.value?:typed(saved,maxFps)?:RegistryDefaults.FPS
  /**
   * The phone's: 90 and 120 too when its screen has a mode at that rate ([refresh], in Hz; 119.88 is 120) and its decoder reaches it.
   */
  fun frameRates(maxFps:Int?,refresh:List<Float>)=PHONE_FRAME_RATES.filter{it==30||it==60||(maxFps?:0)>=it&&refresh.any{r->kotlin.math.abs(r-it)<=1}}.map{Choice(it,"$it")}
  /** The phone's frame rate in effect: the saved one when offered or typed and reached, Display refresh as it is or unset, one above what this phone offers reads as its most, else 60. */
  fun frameRate(saved:Int,maxFps:Int?,refresh:List<Float>)=if(saved==DISPLAY_REFRESH||saved==0)DISPLAY_REFRESH else frameRates(maxFps,refresh).let{c->
   (c.firstOrNull{it.value==saved}?.value?:typed(saved,maxFps)?:c.lastOrNull{saved>60&&it.value<=saved}?.value)?:RegistryDefaults.FPS}
  /** Auto, always, and the codecs this device decodes (null is unknown: all). Auto names what it [resolved] to where that is known: "Auto (HEVC)". */
  fun codecs(supported:List<String>?,resolved:String?=null)=CODECS.filter{it.value=="auto"||supported==null||it.value in supported}
   .map{c->if(c.value!="auto")c else Choice("auto",autoCodecLabel(resolved))}
  fun autoCodecLabel(resolved:String?)=CODECS.firstOrNull{it.value==resolved&&resolved!="auto"}?.let{"Auto (${it.label})"}?:"Auto"
  val CODECS=listOf(Choice("auto","Auto"),Choice("h264","H.264"),Choice("hevc","HEVC"),Choice("av1","AV1"))
  /** The desktop's marked points (`streaming.bitrate` in settings_registry.rs), in Mbps; 0 is Automatic. */
  val BITRATE_STEPS=listOf(0,5,10,15,20,30,45,60,90,120,180,240,360)
  /** The fixed values: Automatic is its own switch, as on the desktop. */
  val FIXED_BITRATES=BITRATE_STEPS.filter{it>0}
  /** What the desktop's switch sets when Automatic is turned off (settingsData.ts `auto-bitrate`). */
  const val FIXED_BITRATE=20
  fun bitrateLabel(mbps:Int)=if(mbps==0)"Automatic" else "$mbps Mbps"
  /** The registry's `streaming.max_bitrate` choices, in Mbps; 0 is Automatic. */
  val MAX_BITRATES=listOf(0,20,30,40,50,60,80,100,150).map{Choice(it,bitrateLabel(it))}
  val AUDIO_CODECS=listOf(Choice("opus","Opus"),Choice("pcm","PCM"),Choice("dolby","Dolby Digital"))
  val AUDIO_LAYOUTS=listOf(Choice("stereo","Stereo"),Choice("5.1","5.1 surround"),Choice("7.1","7.1 surround"))
  val TV_LIBRARY_LAYOUTS=listOf(Choice("shelf","Shelf"),Choice("grid","Grid"))
  val FEC_MODES=listOf(Choice("adaptive","Adaptive"),Choice("on","On"),Choice("off","Off"))
  val CHROMAS=listOf(Choice("420","4:2:0"),Choice("444","4:4:4"))
  val AUDIO_FRAMES=listOf(Choice("5","5 ms"),Choice("10","10 ms"))
  private fun readFecMode(prefs:SharedPreferences):String {
   if(!prefs.contains("fec"))return RegistryDefaults.FEC
   return when(val saved=prefs.all["fec"]){
    true->"on";false->"off"
    else->FEC_MODES.firstOrNull{it.value==saved}?.value?:RegistryDefaults.FEC
   }
  }
  val MATCH_REFRESH=listOf(Choice("off","Off"),Choice("match","Match"),Choice("lower","Match and allow lower"))
  /** The late packet window in ms for a Latency choice: 40, 80 or 120 (only 80 is measured). */
  fun lateWindowMs(latency:String)=when(latency){"low"->40;"quality"->120;else->80}
  /** The stored choice, else the two old switches (match off is Off; both on is Match and allow lower), else the default. */
  private fun readMatchRefresh(prefs:SharedPreferences):String {
   prefs.getString("match_refresh_mode",null)?.takeIf{v->MATCH_REFRESH.any{it.value==v}}?.let{return it}
   if(!prefs.contains("match_refresh")&&!prefs.contains("refresh_reduction"))return RegistryDefaults.MATCH_REFRESH_MODE
   return when{!prefs.getBoolean("match_refresh",true)->"off";prefs.getBoolean("refresh_reduction",false)->"lower";else->"match"}
  }
  val FRAME_PACINGS=listOf(Choice("auto","Auto"),Choice("off","Off"))
  val LATENCIES=listOf(Choice("low","Lowest latency"),Choice("balanced","Balanced"),Choice("quality","Smoothest"))
 }
}
