package app.mygs.core.stream

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.mygs.receiver.DecodeSupport
import app.mygs.receiver.StreamPreferences
import org.json.JSONObject
import app.mygs.core.settings.*

/**
 * The `playing_display` this device sends with launch and stream: the screen, what its decoders
 * play, and the owner's picture choices from Settings.
 */
object StreamSetup {
 /**
  * [support] caps the choices to this device; a size that is the screen's own is sent as no cap.
  * [refresh] is a phone's screen refresh rates in Hz: it offers 90 and 120 by them. Null is the TV, whose list is 30, 60 and 120.
  * [hz] is the screen's refresh now, for Display refresh. The delivery choices MyGS fixes are sent
  * with their fixed values ([FIXED]); the late packet window follows Latency.
  */
 fun preferences(s:ClientSettings,support:DecodeSupport?=null,refresh:List<Float>?=null,hz:Float?=null):StreamPreferences {
  // Follow the game asks for this device's own size, as the current screen does: resolution is 0 and no exact mode.
  val height=ClientSettings.resolution(s.resolution.takeIf{s.exactResolution==null}?:0,support?.maxHeight)
  return StreamPreferences(
   codec=StreamPreferences.Codec.entries.firstOrNull{it.wire==s.codec&&(support==null||s.codec in support.codecs)}?:StreamPreferences.Codec.AUTO,
   maxHeight=height.takeIf{it<ClientSettings.resolutions(support?.maxHeight).last().value},
   maxFps=ClientSettings.streamRate(s.fps,support?.maxFps,refresh,hz),
   bitrateKbps=s.bitrateMbps.takeIf{it>0}?.let{it*1000},
   maxBitrateMbps=s.maxBitrateMbps.takeIf{it>0},
   hdr=s.hdr,
   audioCodec=audioWire(s),
   audioChannels=when(s.audioChannels){"5.1"->6;"7.1"->8;else->2},
   dolby=s.audioCodec=="dolby",
   videoTransport=VIDEO_TRANSPORT,
   fec=s.fec,
   fecAdaptive=s.fecMode=="adaptive",
   lossRecovery=LOSS_RECOVERY,
   lateWindowMs=s.lateWindowMs,
   earlyLoss=true,
   audioFec=true,
   frameCap=FRAME_CAP,
   pacing=true,
   gameMode=true,
   chroma444=s.chroma=="444",
   audio=s.streamAudio,
   audioFrameMs=s.audioFrame.toInt(),
   packetSize=PACKET_SIZE,
  )
 }
 // What MyGS decides for every stream. The request fields stay, so a 0.31.0 host reads what it always did.
 private const val VIDEO_TRANSPORT="udp"
 private const val LOSS_RECOVERY="request"
 private const val FRAME_CAP="single"
 private const val PACKET_SIZE="standard"
 /** The phone's [support] capped to its own [screen] (width and height in either orientation): it never offers a picture larger than it shows. */
 fun phoneSupport(support:DecodeSupport?,screen:Pair<Int,Int>?):DecodeSupport? {
  if(support==null||screen==null)return support
  val (long,short)=maxOf(screen.first,screen.second) to minOf(screen.first,screen.second)
  return support.copy(maxWidth=minOf(maxOf(support.maxWidth,support.maxHeight),long),maxHeight=minOf(minOf(support.maxWidth,support.maxHeight),short))
 }
 /** Dolby is asked for beside Opus, which plays wherever the bitstream does not apply. */
 private fun audioWire(s:ClientSettings)=if(s.audioCodec=="pcm")"raw_pcm" else "opus"
 /** What each attach decides on a running game, from Settings: the fields [forResume] takes from its `wanted`. */
 fun attach(s:ClientSettings):JSONObject=JSONObject()
  .put("bitrate_kbps",s.bitrateMbps.takeIf{it>0}?.times(1000)?:JSONObject.NULL)
  .apply{if(s.maxBitrateMbps>0)put("max_bitrate_mbps",s.maxBitrateMbps)}
  .put("audio_codec",audioWire(s))
  .put("fec",s.fec)
  .apply{if(s.fecMode=="adaptive")put("fec_adaptive",true)}
  .put("video_transport",VIDEO_TRANSPORT)
  .put("loss_recovery",LOSS_RECOVERY)
  .put("late_window_ms",s.lateWindowMs)
  .put("early_loss",true)
  .put("frame_cap",FRAME_CAP)
  .put("pacing",true)
  .put("audio",s.streamAudio)
  .put("audio_frame_ms",s.audioFrame.toInt())
  .put("packet_size",PACKET_SIZE)
  .put("audio_fec",true)
 private val ATTACH=listOf("bitrate_kbps","max_bitrate_mbps","audio_codec","fec","fec_adaptive","fec_scheme")
 private val DELIVERY=listOf("video_transport","loss_recovery","late_window_ms","early_loss","frame_cap","pacing","audio","audio_frame_ms","packet_size","audio_fec")
 /** [a] and [b] ask the same of an attach: no reconnect is needed. */
 fun sameAttach(a:JSONObject,b:JSONObject)=ATTACH.all{k->attachValue(a,k)==attachValue(b,k)}
 /**
  * [a] and [b], two answers of [attach], carry the same delivery choices. They are compared with each other, not with
  * the request in use: a launch's request leaves out the ones at their default.
  */
 fun sameDelivery(a:JSONObject,b:JSONObject)=DELIVERY.all{k->attachValue(a,k)==attachValue(b,k)}
 /** [also]: something else an attach decides changed (a delivery choice, this device's playback, the controller seats). */
 fun needsReattach(current:JSONObject,next:JSONObject,reconnecting:Boolean,livePending:Boolean,also:Boolean=false)=
  !reconnecting&&!livePending&&(also||!sameAttach(current,next))
 private fun attachValue(o:JSONObject,k:String)=o.opt(k)?.takeIf{it!=JSONObject.NULL}?.toString()
 /** The fixed bitrate a `playing_display` asks for, in Mbps; 0 is Automatic. */
 fun bitrateMbps(display:JSONObject)=display.optInt("bitrate_kbps",0)/1000
 /** [display] with another bitrate and nothing else changed: all a running game's stream can change (the host fixes its size, rate, codec and HDR at launch). */
 fun withBitrate(display:JSONObject,mbps:Int):JSONObject=JSONObject(display.toString()).put("bitrate_kbps",if(mbps>0)mbps*1000 else JSONObject.NULL).put("adaptive_bitrate",mbps<=0)
 /** Keep the running game's picture from [old] and carry over the attach preferences from [wanted]. */
 fun forResume(old:JSONObject,wanted:JSONObject):JSONObject=withBitrate(old,bitrateMbps(wanted))
  .put("max_bitrate_mbps",wanted.opt("max_bitrate_mbps"))
  .put("audio_codec",wanted.opt("audio_codec")?:JSONObject.NULL)
  .put("fec",wanted.opt("fec")?:JSONObject.NULL)
  .put("fec_adaptive",wanted.opt("fec_adaptive").takeIf{it==true})
  .put("fec_scheme",wanted.opt("fec_scheme"))
  .apply{DELIVERY.forEach{key->wanted.opt(key)?.let{put(key,it)}}}
 /**
  * The largest size and rate this device decodes and shows, from the request's `supported` modes: live sizes may go up
  * to it, not only to the size the stream started at.
  */
 fun decoderLimits(display:JSONObject):Triple<Int,Int,Int>? {
  val modes=display.optJSONArray("supported")?:return null
  val all=(0 until modes.length()).mapNotNull{index->
   val mode=modes.optJSONArray(index)?:return@mapNotNull null
   Triple(mode.optInt(0),mode.optInt(1),mode.optInt(2))
  }
  val (width,height)=all.maxWithOrNull(compareBy({it.first.toLong()*it.second},{it.first}))?:return null
  return Triple(width,height,minOf(all.maxOf{it.third},display.optInt("max_fps",240)))
 }

 /** Each attach offers the original decoder ceilings. The host keeps the game's committed mode. */
 class SessionDisplay(var request:JSONObject) {
  val decoderLimits=decoderLimits(request)
  var facts by mutableStateOf<StreamFacts?>(null)
  var awaitingFormat=false;private set

  fun expectFormat(applied:Map<String,Any?>):Boolean {
   val current=facts?:return false
   val size=parseResolution(applied["display.resolution"] as? String)
   val rate=(applied["display.fps"] as? Number)?.toInt()
   awaitingFormat=(size!=null&&size!=(current.width to current.height))||(rate!=null&&rate!=current.fps)
   return awaitingFormat
  }

  fun finishFormat(reply:JSONObject?=null){
   if(reply?.optBoolean("ok")==true){
    // A live-format-v1 host also names the codec and HDR mode of a codec change.
    facts=facts?.let{it.copy(width=reply.getInt("width"),height=reply.getInt("height"),fps=reply.getInt("fps"),
     codec=reply.optString("codec",it.codec),hdr=reply.optBoolean("hdr",it.hdr))}
   }
   awaitingFormat=false
  }
 }

 /**
  * This device's own playback, decided when a [app.mygs.receiver.Playback] is built: the audio cushion and the audio track. A change rebuilds the playback with the reattach when the overlay closes.
  */
 data class Playback(val latency:String,val audioEffects:Boolean){
  companion object{fun of(s:ClientSettings)=Playback(s.latency,s.systemAudioEffects)}
 }

 /** An explicit action chosen on the game page, when there is one. */
 fun launchOptions(launchAction:String?=null):JSONObject=JSONObject()
  .apply{launchAction?.let{put("launch_action",it)}}
 /** The saved exact mode and rate, rechecked by [probe] on this display; [hz] is its refresh now, for Display refresh. */
 fun savedPicture(
  settings:ClientSettings,support:DecodeSupport?,hz:Float?=null,
  probe:(StreamPreferences,Pair<Int,Int>?,Int?)->JSONObject?,
 ):JSONObject? = follow(probe(preferences(settings,support,hz=hz),parseResolution(settings.exactResolution),settings.fps.takeIf(ClientSettings::validFps)),settings)
 /** A launch of a game whose Resolution is Follow the game asks the host for Follow (`follow-launch-v1`); the native bridge drops it for an older host. */
 fun follow(display:JSONObject?,settings:ClientSettings)=display?.apply{if(settings.followGame)put("follow_game",true)}
}
