package app.mygs.core.settings

import app.mygs.core.emulator.*
import app.mygs.core.stream.*
import app.mygs.receiver.DecodeSupport
import app.mygs.receiver.LatencyProfile
import app.mygs.receiver.HapticMode

// What each Settings category holds on a receiver (the TV and the phone draw the same rows their
// own way). The names, groups and help follow the desktop (core/src/settings_registry.rs); only what a receiver decides is here. [device] is the
// receiver's own word in the help: "TV" or "phone".

/** What a row explains: its name (also its label), what it does, and its facts as label and value lines. "Takes effect" says when a change applies. */
class SettingInfo(val title:String,val text:String,val facts:List<Pair<String,String>> = emptyList())

/** One row of a page, without its drawing: [key] is unique on the screen. */
sealed class RowSpec(val key:String,val info:SettingInfo){
 /** Why the last change of this row was not taken, drawn under it; null for none. */
 var failed:String?=null
 class Toggle(key:String,info:SettingInfo,val value:Boolean,val change:(Boolean)->Unit):RowSpec(key,info)
 class Pick<T>(key:String,info:SettingInfo,val choices:List<Choice<T>>,val value:T,val change:(T)->Unit):RowSpec(key,info){
  /** Choosing the shown value sends it again. */
  var reselect=false
  /** The words for [value] while it is none of [choices]; null shows the first choice. */
  var unlisted:String?=null
 }
 class Slider(key:String,info:SettingInfo,val value:Int,val range:SliderRange,val change:(Int)->Unit,val format:(Int)->String={"$it"}):RowSpec(key,info)
 /** A value shown, or something opened with [open]; [emulator] puts that emulator's logo before it. */
 class Link(key:String,info:SettingInfo,val value:String,val emulator:String?=null,val open:(()->Unit)?=null):RowSpec(key,info)
 /**
  * A typed value: [value] shown on the row, [fields] (label to text) edited under it. [save] keeps a valid draft and
  * returns null, else the field at fault and why; [clear], when set, takes the typed value away.
  */
 class Entry(key:String,info:SettingInfo,val value:String,val fields:List<Pair<String,String>>,val save:(List<String>)->Pair<Int,String>?,val clear:(()->Unit)?=null):RowSpec(key,info)
 /** A served row this device may not change or does not know: [line] ("Do this on Den", "Open on Den") in place of a value. */
 class Locked(key:String,info:SettingInfo,val line:String):RowSpec(key,info)
}

/** A group's icon: a desktop section's (by id or name), a host's, or an emulator's own logo. */
sealed interface GroupIcon {
 data class Section(val id:String):GroupIcon
 data object Host:GroupIcon
 data class Emulator(val id:String):GroupIcon
}
/** [advanced]: the rows of the group's Advanced page, opened by an "Advanced" row after [rows]. The play overlay puts the same rows on its Advanced page. */
class RowGroup(val id:String,val title:String,val icon:GroupIcon,val rows:List<RowSpec>,val advanced:List<RowSpec> = emptyList()){
 val all get()=rows+advanced
}
/** The row that opens [group]'s Advanced page, last in the group. */
fun advancedKey(group:String)="advanced:$group"
/**
 * What a Settings category draws: with [open] null each group's rows, then its "Advanced" row where it has such rows;
 * else only the Advanced page of the group [open]. [show] opens a group's Advanced page; Back returns to its row.
 */
fun withAdvanced(groups:List<RowGroup>,open:String?,show:(String)->Unit):List<RowGroup> {
 groups.firstOrNull{it.id==open&&it.advanced.isNotEmpty()}?.let{g->return listOf(RowGroup(g.id,"${g.title} · Advanced",g.icon,g.advanced))}
 return groups.map{g->if(g.advanced.isEmpty())g else RowGroup(g.id,g.title,g.icon,g.rows+RowSpec.Link(advancedKey(g.id),SettingInfo("Advanced",""),"",open={show(g.id)}))}
}

fun codecNames(s:DecodeSupport)=s.codecs.joinToString(", ",transform=::codecName)
fun hdrText(s:DecodeSupport)=if(s.hdr)"HDR10" else s.hdrUnavailable?:"No HDR"
fun screenText(s:DecodeSupport)="${s.maxWidth} × ${s.maxHeight}"
/** The largest picture this device shows, as width and height; null unknown. */
fun screenSize(s:DecodeSupport?)=s?.takeIf{it.maxWidth>0&&it.maxHeight>0}?.let{it.maxWidth to it.maxHeight}

/** Decided when a game starts: a running game keeps what it started with (the host refuses a resume with another codec). */
val NEXT_LAUNCH="Takes effect" to "Next launch"
/** Decided each time this receiver starts or resumes a stream. */
val NEXT_STREAM="Takes effect" to "Next play or resume"
/** Settings' Controllers: false merges every pad into one player, true seats each in its own slot. */

/** One action: copies this device's decoder report to the clipboard, for a bug report from hardware nobody else has. */
fun deviceReportRows(copy:()->Unit)=RowGroup("device","This device",GroupIcon.Section("display"),listOf(
 RowSpec.Link("app:device_report",SettingInfo("Copy device report","Copies what this device decodes (codec, largest size and rate, hardware or software) to the clipboard, to send with a bug report.",listOf("Takes effect" to "Now")),"",open=copy),
))

/** The performance bar and the stream stats overlay beside it: in App on the TV, in Stats on the phone. The bar's place shows only while the bar is on. */
fun playingRows(s:ClientSettings)=RowGroup("playing","While playing",GroupIcon.Section("display"),listOfNotNull(
 RowSpec.Toggle("app:stats",SettingInfo("Performance bar","Show the stream's figures over the game while it plays.",listOf("Default" to "Off")),s.stats,s::changeStats),
 if(!s.stats)null else RowSpec.Pick("app:stats_position",SettingInfo("Bar position","Where the performance bar sits over the game.",listOf("Default" to "Top centre")),BarPosition.PLACES,BarPosition.of(s.barPosition).id,s::changeBarPosition),
 RowSpec.Toggle("streaming:stats_overlay",SettingInfo("Stream stats overlay","Show stream statistics while playing.",listOf("Default" to "Off")),s.statsOverlay,s::changeStatsOverlay),
))

/** Controllers and Capture mouse: the TV's Controller category, the phone's Input. */
fun captureMouseRow(s:ClientSettings)=RowSpec.Toggle("app:capture_mouse",SettingInfo("Capture mouse","Lock an attached mouse to the game for raw, unlimited motion. Off keeps the pointer free.",listOf("Default" to "On",NEXT_STREAM)),s.captureMouse,s::changeCaptureMouse)

/** The TV's Controller category. */

/** [rates] are the frame rates offered, [rate] the one in effect and [upTo] the most this receiver shows: the TV's by default. */
fun pictureRows(s:ClientSettings,sup:DecodeSupport?,device:String,
 rates:List<Choice<Int>> = ClientSettings.frameRates(sup?.maxFps),rate:Int=ClientSettings.frameRate(s.fps,sup?.maxFps),upTo:Int?=sup?.maxFps)=listOf(
 RowGroup("display","Display",GroupIcon.Section("display"),listOf(
  RowSpec.Pick("picture:resolution",SettingInfo("Resolution","The largest picture this $device asks a host for. The game and the host may send less.",
   listOfNotNull(sup?.let{"This $device" to screenText(it)},"Default" to "This $device's screen",NEXT_LAUNCH)),
   ClientSettings.resolutionChoices(screenSize(sup)),ClientSettings.resolutionChoice(s.resolution,screenSize(sup)),s::changeResolution),
  RowSpec.Pick("picture:fps",SettingInfo("Frame rate","The most frames a second this $device asks for. Display refresh follows the screen. The game and the host still need to reach it.",
   listOfNotNull(upTo?.let{"This $device" to "Up to $it"},"Default" to "60",NEXT_LAUNCH)),frameRateChoices(rates,rate),rate,s::changeFps),
  RowSpec.Toggle("picture:hdr",SettingInfo("HDR","Use HDR when the game, the host and this $device support it.",
   listOfNotNull(sup?.let{"This $device" to hdrText(it)},"Default" to "On",NEXT_LAUNCH)),s.hdr,s::changeHdr),
  RowSpec.Pick("streaming:frame_pacing",SettingInfo("Frame pacing","Auto shows one frame per screen refresh and lets up to two wait for theirs. Off shows the newest frame at once: a little quicker, but frames are skipped when decoding is uneven.",
   listOf("Default" to "Auto",NEXT_STREAM)),ClientSettings.FRAME_PACINGS,s.framePacing,s::changeFramePacing),
  RowSpec.Pick("streaming:match_refresh",SettingInfo("Match refresh rate","Switch this $device's screen to a refresh rate that fits the stream's frame rate, at the same resolution. Match never lowers the screen's rate. Off only hints the rate.",
   listOf("Default" to "Match",NEXT_STREAM)),ClientSettings.MATCH_REFRESH,s.matchRefreshMode,s::changeMatchRefresh),
 )),
)

/** Display refresh first, then [rates], and a typed [rate] that is not among them. */
fun frameRateChoices(rates:List<Choice<Int>>,rate:Int)=listOf(ClientSettings.DISPLAY_REFRESH_CHOICE)+rates+
 listOfNotNull(Choice(rate,"$rate").takeIf{rate!=ClientSettings.DISPLAY_REFRESH&&rates.none{it.value==rate}})

/** [codec] is what Video codec's Auto resolved to, where known: the running stream's, else the last stream's. */
fun streamingRows(s:ClientSettings,sup:DecodeSupport?,device:String,codec:String?=s.lastCodec):List<RowGroup> {
 val cushion=LatencyProfile.parse(s.latency)
 return listOf(
  RowGroup("video","Video",GroupIcon.Section("video"),listOf(
   RowSpec.Pick("streaming:codec",SettingInfo("Video codec","Auto chooses a codec this $device and the host both handle.",listOfNotNull(sup?.let{"This $device" to codecNames(it)},"Default" to "Auto",NEXT_LAUNCH)),
    ClientSettings.codecs(sup?.codecs,codec),s.codec,s::changeCodec),
   // As on the desktop: the switch, and the fixed value under it only while it is off.
   autoBitrateRow(s,s::changeAutoBitrate),
   // Only Automatic is held to Maximum bitrate, so it takes the place of the fixed value.
   if(s.bitrateMbps==0)RowSpec.Pick("streaming:max_bitrate",SettingInfo("Maximum bitrate","The most Automatic bitrate uses on this $device. Lower it if the picture pauses on this connection.",listOf("Default" to "Automatic",NEXT_STREAM)),
    ClientSettings.MAX_BITRATES,s.maxBitrateMbps,s::changeMaxBitrate)
   else RowSpec.Slider("streaming:bitrate",SettingInfo("Bitrate","A fixed bitrate from the marked points. More keeps more detail but needs a reliable connection.",listOf("Range" to "5 to 360 Mbps",NEXT_STREAM)),
    s.bitrateMbps,SliderRange(ticks=ClientSettings.FIXED_BITRATES),s::changeBitrateMbps,ClientSettings::bitrateLabel),
  ),listOfNotNull(
   // Only where a decoder here reports 4:4:4: elsewhere the choice could do nothing.
   RowSpec.Pick("streaming:chroma",SettingInfo("Chroma","4:4:4 keeps small text and coloured edges sharp, mostly on a desktop. Needs a host that supports it.",listOf("Default" to "4:2:0",NEXT_LAUNCH)),
    ClientSettings.CHROMAS,s.chroma,s::changeChroma).takeIf{sup?.chroma444==true},
  )),
  RowGroup("audio","Audio",GroupIcon.Section("audio"),listOf(
   RowSpec.Toggle("streaming:stream_audio",SettingInfo("Stream audio","Off keeps the game's sound on the host and sends none.",listOf("Default" to "On",NEXT_STREAM)),s.streamAudio,s::changeStreamAudio),
   RowSpec.Pick("streaming:audio_channels",SettingInfo("Sound layout","5.1 or 7.1 sends surround sound when this $device's sound output plays it.",listOf("Default" to "Stereo",NEXT_LAUNCH)),
    ClientSettings.AUDIO_LAYOUTS,s.audioChannels,s::changeAudioChannels),
   RowSpec.Toggle("streaming:microphone",SettingInfo("Microphone","Send this $device's microphone to the game.",listOf("Default" to "Off",NEXT_STREAM)),s.microphone,s::changeMicrophone),
  ),listOf(
   RowSpec.Pick("streaming:audio",SettingInfo("Audio codec","Opus compresses the game's sound. PCM sends it uncompressed and needs more bandwidth. Dolby Digital sends 5.1 to a sound bar or AV receiver on HDMI ARC and adds about 60 ms of sound delay; it applies from the next launch.",listOf("Default" to "Opus",NEXT_STREAM)),
    ClientSettings.AUDIO_CODECS,s.audioCodec,s::changeAudioCodec),
   RowSpec.Toggle("streaming:system_audio_effects",SettingInfo("System audio effects","Let this $device's equalizer or Dolby processing change the game's sound. Adds audio latency.",listOf("Default" to "Off",NEXT_STREAM)),s.systemAudioEffects,s::changeSystemAudioEffects),
   RowSpec.Pick("streaming:audio_frame",SettingInfo("Audio packet length","10 ms halves the audio packets for a slow $device and adds 5 ms of sound delay.",listOf("Default" to "5 ms",NEXT_STREAM)),
    ClientSettings.AUDIO_FRAMES,s.audioFrame,s::changeAudioFrame),
  )),
  RowGroup("delivery","Delivery",GroupIcon.Section("delivery"),listOf(
   RowSpec.Pick("streaming:latency",SettingInfo("Latency","How much sound this $device keeps ready and how long it waits for a late video packet. Less is quicker. More rides out an unsteady connection.",
    listOf("Sound held" to "${cushion.baseMs} to ${cushion.maxMs} ms","Late packet window" to "${s.lateWindowMs} ms","Default" to "Lowest latency",NEXT_STREAM)),ClientSettings.LATENCIES,s.latency,s::changeLatency),
  ),listOf(
   RowSpec.Pick("streaming:fec",SettingInfo("Forward error correction","Send recovery data for lost packets.",listOf("Default" to "Adaptive",NEXT_STREAM)),ClientSettings.FEC_MODES,s.fecMode,s::changeFec),
  )),
 )
}

/** Automatic bitrate: a view of `streaming.bitrate` 0 that stays app-drawn (settings inventory, chrome); [change] saves it. */
fun autoBitrateRow(s:ClientSettings,change:(Boolean)->Unit)=RowSpec.Toggle("streaming:auto_bitrate",SettingInfo("Automatic bitrate","Start from recent delivery on this connection and adjust the bitrate during play.",listOf("Default" to "On",NEXT_STREAM)),s.bitrateMbps==0,change)

/** One short pulse where the game's rumble plays, at the chosen strength: an app action, not a setting. */
fun testVibrationRow(test:()->Unit)=RowSpec.Link("app:test_vibration",SettingInfo("Test vibration","A short pulse where the game's rumble plays, at this strength.",listOf("Takes effect" to "Now")),"",open=test)

/**
 * The served page's groups with the rows that stay app-drawn (settings inventory, chrome) where they stood: Automatic
 * bitrate before the bitrate rows, Test vibration after the strength while vibration is on, [updates] after the
 * update check; null in a build without the updater, which leaves the check out too. [autoBitrate] saves the switch and reads the page again.
 */
fun withChrome(groups:List<RowGroup>,s:ClientSettings,autoBitrate:(Boolean)->Unit,test:(()->Unit)?=null,updates:List<RowSpec>?=emptyList()):List<RowGroup> =groups.mapNotNull{g->
 fun RowGroup.with(rows:List<RowSpec>)=RowGroup(id,title,icon,rows,advanced)
 fun List<RowSpec>.after(key:String,extra:List<RowSpec>):List<RowSpec> {val i=indexOfFirst{it.key==key};return if(i<0||extra.isEmpty())this else take(i+1)+extra+drop(i+1)}
 val keys=g.rows.map{it.key}
 when {
  "streaming.video_codec" in keys->g.with(g.rows.after("streaming.video_codec",listOf(autoBitrateRow(s,autoBitrate))))
  "input.haptic_strength" in keys&&test!=null->g.with(g.rows.after("input.haptic_strength",listOf(testVibrationRow(test))))
  "updates.check_host" in keys&&updates==null->g.with(g.rows.filter{it.key!="updates.check_host"}).takeIf{it.rows.isNotEmpty()||it.advanced.isNotEmpty()}
  "updates.check_host" in keys->g.with(g.rows.after("updates.check_host",updates.orEmpty().filter{it.key!="updates.check_host"}))
  else->g
 }
}

// The phone's categories: App holds only the look and the navigation
// sounds; picture fit joins Picture; the controller is Input; the performance bar is Stats. The
// rows keep their keys and stored values.

/** The phone's Picture: the TV's rows for this phone's screen, then how the picture fits it. */
fun phonePictureRows(s:ClientSettings,sup:DecodeSupport?,rates:List<Choice<Int>>,rate:Int,upTo:Int?)=pictureRows(s,sup,"phone",rates,rate,upTo).map{g->
 if(g.id!="display")g else RowGroup(g.id,g.title,g.icon,g.rows+RowSpec.Toggle("picture:avoid_cutout",SettingInfo("Avoid cutout","Stream the screen's size less the camera cutout, so no part of the picture sits behind it.",listOf("Default" to "Off",NEXT_LAUNCH)),
  s.avoidCutout,s::changeAvoidCutout)+RowSpec.Pick("app:picture_fit",SettingInfo("Picture fit","Fit shows the whole picture, Fill fills the screen and crops the edges, Stretch fills it and changes the shape.",listOf("Default" to "Fit",NEXT_STREAM)),
  ClientSettings.PICTURE_FITS,s.pictureFit,s::changePictureFit))
}

/** Swap face buttons (input.swap_face_buttons), on the TV and the phone. */
fun swapFaceRow(s:ClientSettings)=RowSpec.Toggle("app:swap_face_buttons",SettingInfo("Swap face buttons","Swap A with B and X with Y for the game.",listOf("Default" to "Off",NEXT_STREAM)),s.swapFaceButtons,s::changeSwapFaceButtons)

/** Mouse options (streaming.swap_mouse_buttons, streaming.reverse_scroll), on the phone. */
fun mouseRows(s:ClientSettings)=listOf(
 RowSpec.Toggle("app:swap_mouse_buttons",SettingInfo("Swap mouse buttons","Swap the left and right buttons of a mouse for the game.",listOf("Default" to "Off",NEXT_STREAM)),s.swapMouseButtons,s::changeSwapMouseButtons),
 RowSpec.Toggle("app:reverse_scroll",SettingInfo("Reverse scroll","Flip the direction of the mouse wheel for the game.",listOf("Default" to "Off",NEXT_STREAM)),s.reverseScroll,s::changeReverseScroll),
)

/** The phone's Input: the on-screen controller, vibration and its test, the buttons and the sticks. [test] plays a short pulse. */
fun phoneInputRows(s:ClientSettings,test:()->Unit)=listOf(
 RowGroup("controller","Controller",GroupIcon.Section("controller"),listOfNotNull(
  RowSpec.Pick("app:on_screen",SettingInfo("On-screen controller","Auto shows it while no controller is connected to this phone. With controller keeps the on-screen controls visible when a pad is connected. The in-game panel changes it for one game.",listOf("Default" to "Auto",NEXT_STREAM)),
   ClientSettings.ON_SCREEN,s.onScreen,s::changeOnScreen),
  RowSpec.Pick("app:haptics",SettingInfo("Vibration","Where the game's rumble plays: the connected controller, this phone, or both.",listOf("Default" to "Both",NEXT_STREAM)),
   ClientSettings.HAPTICS,s.haptics,s::changeHaptics),
  if(s.haptics==HapticMode.OFF)null else RowSpec.Pick("app:strength",SettingInfo("Vibration strength","How strongly the rumble plays.",listOf("Default" to "Medium",NEXT_STREAM)),
   ClientSettings.STRENGTHS,s.strength,s::changeStrength),
  if(s.haptics==HapticMode.OFF)null else testVibrationRow(test),
  swapFaceRow(s),
  *mouseRows(s).toTypedArray(),
  captureMouseRow(s),
  RowSpec.Pick("app:touch_mode",SettingInfo("Touch mode","Trackpad moves the pointer. Direct touch points where you touch, on a host that supports it. Two fingers right-click and scroll, three fingers type.",listOf("Default" to "Trackpad",NEXT_STREAM)),
   ClientSettings.TOUCH_MODES,s.touchMode,s::changeTouchMode),
  RowSpec.Slider("app:touch_sensitivity",SettingInfo("Touch sensitivity","How far the pointer and scroll move for a finger's movement.",listOf("Default" to "100%","Range" to "50 to 300%",NEXT_STREAM)),
   s.touchSensitivity,ClientSettings.TOUCH_SENSITIVITY,s::changeTouchSensitivity){"$it%"},
  RowSpec.Slider("app:deadzone",SettingInfo("Stick deadzone","Stick movement under this is ignored, so a resting stick does not drift.",listOf("Default" to "5%","Range" to "0 to 30%",NEXT_STREAM)),
   s.deadzone,ClientSettings.DEADZONE,s::changeDeadzone){"$it%"},
 )),
)

/** Each answering host's extensions. The screen draws the open extension's page. */
fun extensionRows(pane:ExtensionPane,hostName:(String)->String,device:String,opened:()->Unit):List<RowGroup> {
 if(pane.open!=null)return emptyList()
 return pane.lists.filter{it.value.isNotEmpty()}.map{(host,list)->
  val name=hostName(host)
  RowGroup("host:$host",name,GroupIcon.Host,list.map{e->
   val facts=listOf("Host" to name,"Version" to e.version,"Status" to e.status).filter{it.second.isNotEmpty()}
   val value=listOf(e.version,e.status).filter{it.isNotEmpty()}.joinToString(" · ")
   RowSpec.Link(extensionRow(host,e.id),SettingInfo(e.name,"This $device's own settings for ${e.name}. The host keeps them for each device.",facts),value,e.id){pane.show(host,e,opened)}
  })
 }
}

/** The Extensions category's quiet line while it has no rows. */
fun extensionsQuiet(paired:Boolean,pane:ExtensionPane,online:List<String>):String=when {
 pane.open!=null->"No settings available"
 !paired->"No host paired"
 online.isEmpty()->"No host online"
 !pane.loaded->"Checking"
 else->"No add-ons installed"
}

// About, as the desktop's: its words and order, for a receiver.
val ABOUT_STORY=listOf(
 "MyGS is a game station. It brings every game you own into one library and lets you play any of them from any of your devices, without the usual hassle of launchers, stream setup and scattered settings.",
 "Your games run on your hosts. Pick up a controller at the TV, open a laptop or reach for your phone, choose a game and play. MyGS starts it, streams it and keeps your progress safe.",
)
/** What this app is built with, and each part's license. */
// shortcut: the license texts are not in the APK, so a credit does not open its text as on the desktop; bundle them before the app is distributed.
val ABOUT_CREDITS=listOf("Jetpack Compose" to "Apache-2.0","Kotlin" to "Apache-2.0","Quinn" to "MIT or Apache-2.0","Lucide" to "ISC")
