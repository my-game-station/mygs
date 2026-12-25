package app.mygs.receiver

import android.content.Context
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.view.Display
import org.json.JSONArray
import org.json.JSONObject

/** One decoder's answer for one codec. */
internal class DecoderFacts(val codec:String,val hardware:Boolean,val hdr10:Boolean,val max:Triple<Int,Int,Int>?=null,val chroma444:Boolean=false,val supports:(Int,Int,Int)->Boolean){
 /** The same decoder held to [cap]'s pixel count and rate. */
 fun capped(cap:Triple<Int,Int,Int>)=DecoderFacts(codec,hardware,hdr10,max,chroma444){w,h,fps->w.toLong()*h<=cap.first.toLong()*cap.second&&fps<=cap.third&&supports(w,h,fps)}
}

/** One screen mode: its id, pixel size and refresh rate in Hz. */
data class ScreenMode(val id:Int,val width:Int,val height:Int,val refresh:Float)

/** This device's screen and decoders, as the `playing_display` the native bridge turns into
 * the launch target and stream capabilities. */
object PlayingDisplay {
 private val STANDARD=listOf(3840 to 2160,2560 to 1440,1920 to 1080,1280 to 720,960 to 540,854 to 480)
 /** The TV's decode rates, kept as they were. */
 val RATES=listOf(120,60,30)
 /** The phone's: its screens also run at 90 Hz, and some above 120. */
 val PHONE_RATES=listOf(240,165,144,120,90,60,30)
 private val REPORT_SIZES=listOf(7680 to 4320,3840 to 2160,2560 to 1440,1920 to 1080,1280 to 720)
 private val REPORT_RATES=listOf(240,120,90,60)
 private val MIMES=listOf("h264" to "video/avc","hevc" to "video/hevc","av1" to "video/av01")

 /** Null when no decoder plays any size this screen can show. */
 fun probe(context:Context,display:Display,prefs:StreamPreferences=StreamPreferences(),rates:List<Int> = RATES):JSONObject? =
  probe(context,display,prefs,null,null,rates)

 /** A mode acknowledged by the host can be a custom size or rate. Recheck it on this display. */
 fun probe(context:Context,display:Display,prefs:StreamPreferences,preferredSize:Pair<Int,Int>?,preferredFps:Int?,rates:List<Int> = RATES):JSONObject? {
  val (current,sizes)=screen(context,display)
  DecoderHealth.attach(context)
  return decide(current,sizes,decoderFacts,screenHdr10(display),prefs,preferredSize,preferredFps,rates,DecoderHealth.current.safeMode,display.refreshRate)
   ?.let{audio(it,if(prefs.audioChannels>2||prefs.dolby)runCatching{AudioOutputs.read(context)}.getOrDefault(emptyList()) else emptyList(),prefs)}
 }
 /** Adds the surround layout or the Dolby bitstreams to ask for; a stereo choice or a stereo output adds nothing. */
 internal fun audio(display:JSONObject,outputs:List<OutputFacts>,prefs:StreamPreferences):JSONObject {
  val (channels,passthrough)=AudioOutputs.request(outputs,prefs.audioChannels,prefs.dolby)
  channels?.let{display.put("audio_channels",it)}
  if(passthrough.isNotEmpty())display.put("audio_passthrough",JSONArray(passthrough))
  return display
 }

 /** This device's best decode per codec and bit depth, as sent to hosts; empty when the decoders cannot be read. */
 fun decoderReportJson():JSONArray=runCatching{decoderReport(decoderFacts)}.getOrDefault(JSONArray())

 fun canDecode(codec:String,hdr:Boolean,width:Int,height:Int,fps:Int):Boolean =
  usable(decoderFacts,DecoderHealth.current.safeMode).any{it.codec==codec&&(!hdr||it.hdr10)&&it.supports(width,height,fps)}

 fun support(context:Context,display:Display,rates:List<Int> = RATES):DecodeSupport {
  val (current,sizes)=screen(context,display)
  return summarize(current,sizes,decoderFacts,screenHdr10(display),rates)
 }

 /**
  * The mode to switch the screen to so its refresh equals or is a whole multiple of [fps]; null keeps the screen as
  * it is. Only modes of the current mode's pixel size count. A mode a thousandth off (59.94 for 60) fits, an exact
  * one is better, and a current mode that fits as well as the best stays. Without [allowReduction] no mode under
  * the current refresh is chosen; the lowest fitting one wins. [fpsMillis] is the stream's exact rate x1000 when the
  * host streams the screen's own fractional rate (59940): the mode it was taken from then is the exact fit and stays.
  */
 fun refreshMode(modes:List<ScreenMode>,currentId:Int,fps:Int,allowReduction:Boolean,fpsMillis:Int?=null):Int? {
  val current=modes.firstOrNull{it.id==currentId}?:return null
  if(fps<=0)return null
  if(fpsMillis!=null&&(fpsMillis+999)/1000==fps&&kotlin.math.abs(current.refresh*1000-fpsMillis)<=fpsMillis*0.0002f)return null
  // 0 an exact multiple, 1 its NTSC neighbour, null no fit.
  fun fit(m:ScreenMode):Int? {
   val whole=Math.round(m.refresh/fps)*fps
   if(whole<fps)return null
   val off=kotlin.math.abs(m.refresh-whole)/whole
   return if(off<=0.0002f)0 else if(off<=0.002f)1 else null
  }
  val now=fit(current)
  if(now==0)return null
  val (rank,best)=modes.filter{it.width==current.width&&it.height==current.height&&(allowReduction||it.refresh>=current.refresh-0.5f)}
   .mapNotNull{m->fit(m)?.let{it to m}}.minWithOrNull(compareBy({it.first},{it.second.refresh}))?:return null
  return best.id.takeIf{now==null||rank<now}
 }

 /** A software decoder (H.264 only) plays a game's stream up to this size and rate. */
 val SOFTWARE_CAP=Triple(1280,720,60)
 // shortcut: software HEVC and AV1 decoders are left out as too slow for games; revisit if a TV has none in hardware.
 /** Hardware decoders; a codec with none falls back to software at [SOFTWARE_CAP]. [safe] caps all to the crash-safe mode. */
 internal fun usable(all:List<DecoderFacts>,safe:Boolean=false)=all.groupBy{it.codec}.flatMap{(codec,list)->
  list.filter{it.hardware}.ifEmpty{if(codec=="h264")list.map{it.capped(SOFTWARE_CAP)} else emptyList()}
 }.map{if(safe)it.capped(DecoderHealth.SAFE_MODE) else it}

 private fun rate(decoders:List<DecoderFacts>,codec:String,width:Int,height:Int,maxFps:Int?,rates:List<Int>)=
  rates.filter{maxFps==null||it<=maxFps}.firstOrNull{fps->decoders.any{it.codec==codec&&it.supports(width,height,fps)}}

 private fun candidates(current:Pair<Int,Int>,sizes:List<Pair<Int,Int>>)=
  (listOf(current)+sizes+STANDARD).distinct().filter{(w,h)->w in 64..8192&&h in 64..8192&&w%2==0&&h%2==0}

 /** Auto: HEVC first for HDR or above 1440p, otherwise H264 (cheapest to decode on TVs). */
 internal fun order(codecs:List<String>,hdr:Boolean,width:Int,height:Int,choice:StreamPreferences.Codec):List<String> {
  val auto=if(hdr||width.toLong()*height>2560L*1440)listOf("hevc","av1","h264") else listOf("h264","hevc","av1")
  return (listOfNotNull(choice.wire)+auto).filter{it in codecs}.distinct()
 }

 /** The frame rate x1000 to ask for when [fps] is the screen's own [refreshHz]: 0.1 Hz less, one repeat every 10 s instead of every second. Null leaves the rate alone. */
 internal fun driftGuardMillis(fps:Int,refreshHz:Float):Int? = if(kotlin.math.abs(refreshHz-fps)<0.02f)fps*1000-100 else null
 /** The screen's own rate x1000 when it is fractional (59.94 Hz is 59940) and [fps] is the rate it rounds up to; the host streams that exact rate. Null for a whole-hertz screen. */
 internal fun fractionalMillis(fps:Int,refreshHz:Float):Int? {
  val millis=kotlin.math.round(refreshHz*1000).toInt()
  return millis.takeIf{kotlin.math.abs(refreshHz-kotlin.math.round(refreshHz))>=0.02f&&(it+999)/1000==fps}
 }

 internal fun decide(
  current:Pair<Int,Int>,sizes:List<Pair<Int,Int>>,all:List<DecoderFacts>,screenHdr:Boolean,
  prefs:StreamPreferences,preferredSize:Pair<Int,Int>?=null,preferredFps:Int?=null,rates:List<Int> = RATES,safe:Boolean=false,refreshHz:Float?=null,
 ):JSONObject? {
  val decoders=usable(all,safe)
  // A typed or Display refresh cap (75, 100) is a rate of its own, tried before the listed ones under it.
  val tried=(rates+listOfNotNull(prefs.maxFps)).distinct().sortedDescending()
  // A chosen codec that decodes here narrows every mode to it, as myclient --codec does.
  val pool=prefs.codec.wire?.takeIf{c->decoders.any{it.codec==c}}?.let(::listOf)?:VideoStream.CODECS
  val exactRate=preferredFps?.takeIf{it in 30..240}
  fun mode(w:Int,h:Int):Triple<Int,Int,Int>? {
   val picked=exactRate?.takeIf{fps->decoders.any{it.codec in pool&&it.supports(w,h,fps)}}
    ?:pool.mapNotNull{rate(decoders,it,w,h,prefs.maxFps,tried)}.maxOrNull()
   return picked?.let{Triple(w,h,it)}
  }
  val exact=preferredSize?.let{(w,h)->
   if(w in 64..8192&&h in 64..8192&&w%2==0&&h%2==0)mode(w,h) else null
  }
  val modes=(listOfNotNull(exact)+candidates(current,sizes).filter{(w,h)->
   prefs.maxHeight==null||minOf(w,h)<=prefs.maxHeight
  }.mapNotNull{(w,h)->mode(w,h)}).distinct()
  if(modes.isEmpty())return null
  // The same closest-mode rule as the native bridge, so both pick this mode.
  val (cw,ch)=exact?.let{it.first to it.second}?:current
  val (width,height,fps)=modes.minWith(compareBy({(w,h,_)->(w-cw).toLong().let{it*it}+(h-ch).toLong().let{it*it}},{it.first},{it.second}))
  val codecs=VideoStream.CODECS.filter{c->decoders.any{it.codec==c&&it.supports(width,height,fps)}}
  val hdrCodecs=listOf("hevc","av1").filter{c->decoders.any{it.codec==c&&it.hdr10&&it.supports(width,height,fps)}}
  val hdr=prefs.hdr&&screenHdr&&hdrCodecs.isNotEmpty()
  val preferred=prefs.codec.wire?.takeIf{it in codecs}
  return JSONObject()
   .put("current",JSONArray(listOf(cw,ch)))
   // The screen itself (resolution-follow-v1): a followed stream never streams above it.
   .put("screen",JSONArray(listOf(current.first,current.second)))
   .put("supported",JSONArray(modes.map{JSONArray(it.toList())}))
   .put("codecs",JSONArray(order(codecs,hdr,width,height,prefs.codec)))
   .put("hdr",hdr)
   .put("hdr_codecs",JSONArray(if(hdr||prefs.tenBitSdr)hdrCodecs else emptyList()))
   .apply{if(prefs.tenBitSdr)put("ten_bit_sdr",true);if(prefs.fullRange)put("full_range",true)}
   .put("preferred_codec",preferred?:JSONObject.NULL)
   .put("bitrate_kbps",prefs.bitrateKbps?:JSONObject.NULL)
   .put("adaptive_bitrate",prefs.bitrateKbps==null)
   .apply{prefs.maxBitrateMbps?.let{put("max_bitrate_mbps",it)}}
   .put("max_fps",exactRate?.takeIf{it==fps}?:prefs.maxFps?:JSONObject.NULL)
   .apply{refreshHz?.let{hz->(if(prefs.driftGuard)driftGuardMillis(fps,hz) else null)?:fractionalMillis(fps,hz)}?.let{put("fps_millis",it)}}
   .put("max_height",prefs.maxHeight?:JSONObject.NULL)
   .put("audio_codec",prefs.audioCodec?:JSONObject.NULL)
   .put("fec",prefs.fec?:JSONObject.NULL)
   .apply{if(prefs.fecAdaptive)put("fec_adaptive",true)}
   .put("fec_scheme",prefs.fecScheme)
   .put("video_transport",prefs.videoTransport?:"udp")
   .put("loss_recovery",prefs.lossRecovery?:"request")
   .put("late_window_ms",prefs.lateWindowMs?:80)
   .put("early_loss",prefs.earlyLoss?:true)
   .put("audio_fec",prefs.audioFec?:true)
   .put("frame_cap",prefs.frameCap?:"single")
   .put("pacing",prefs.pacing?:true)
   .put("decoders",decoderReport(all))
   .put("audio",prefs.audio)
   .put("audio_frame_ms",prefs.audioFrameMs)
   .apply{prefs.packetSize?.let{put("packet_size",it)}}
   .apply{
    val chroma=if(prefs.chroma444)VideoStream.CODECS.filter{c->decoders.any{it.codec==c&&it.chroma444&&it.supports(width,height,fps)}} else emptyList()
    if(chroma.isNotEmpty())put("chroma_444",JSONArray(chroma))
   }
 }

 /** A decoder that lists a 4:4:4 output format plays a 4:4:4 stream. Android names no HEVC 4:4:4 profile, so the format is the one signal. */
 internal fun chroma444(colorFormats:IntArray)=MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV444Flexible in colorFormats

 /** Per codec and bit depth, the best decoder's largest size and rate (hardware wins over software), as the wire report. */
 internal fun decoderReport(all:List<DecoderFacts>):JSONArray {
  val out=JSONArray()
  for(codec in VideoStream.CODECS)for(tenBit in listOf(false,true)){
   val best=all.filter{it.codec==codec&&(!tenBit||it.hdr10)&&it.max!=null}
    .maxWithOrNull(compareBy({it.hardware},{it.max!!.first.toLong()*it.max.second},{it.max!!.third}))?:continue
   val (w,h,fps)=best.max!!
   out.put(JSONObject().put("codec",codec).apply{if(tenBit)put("ten_bit",true)}.put("max_width",w).put("max_height",h).put("max_fps",fps).put("hardware",best.hardware))
  }
  return out
 }

 internal fun summarize(current:Pair<Int,Int>,sizes:List<Pair<Int,Int>>,all:List<DecoderFacts>,screenHdr:Boolean,rates:List<Int> = RATES):DecodeSupport {
  val decoders=usable(all)
  val modes=candidates(current,sizes).flatMap{(w,h)->VideoStream.CODECS.mapNotNull{c->rate(decoders,c,w,h,null,rates)?.let{Triple(c,w to h,it)}}}
  val biggest=modes.maxByOrNull{(_,size,_)->size.first.toLong()*size.second}?.second?:(0 to 0)
  val hdrDecoder=decoders.any{d->d.hdr10&&candidates(current,sizes).any{(w,h)->d.supports(w,h,30)}}
  val reason=if(!screenHdr)"Screen has no HDR" else if(!hdrDecoder)"No HDR decoder" else null
  return DecodeSupport(VideoStream.CODECS.filter{c->modes.any{it.first==c}},biggest.first,biggest.second,modes.maxOfOrNull{it.third}?:0,reason==null,reason,decoders.any{it.chroma444})
 }

 @Suppress("DEPRECATION")
 private fun screen(context:Context,display:Display):Pair<Pair<Int,Int>,List<Pair<Int,Int>>> {
  fun size(mode:Display.Mode)=lying(mode.physicalWidth,mode.physicalHeight)
  val modes=display.supportedModes.map(::size)
  // A 4K TV often draws apps at 1080p and offers no 4K mode, yet shows video at the panel's size.
  val panel=if(context.packageManager.hasSystemFeature(android.content.pm.PackageManager.FEATURE_LEANBACK))
   panelSize(systemProperty("sys.display-size")?:systemProperty("vendor.display-size")) else null
  val current=size(display.mode)
  return if(panel!=null&&panel.first.toLong()*panel.second>current.first.toLong()*current.second)panel to (modes+panel) else current to modes
 }
 /** A screen's size as a game is shown on it, lying: a phone held upright at the start asks for the same picture. */
 internal fun lying(a:Int,b:Int)=maxOf(a,b) to minOf(a,b)
 /** "3840x2160" as a TV publishes its panel size; null for anything else. */
 internal fun panelSize(value:String?):Pair<Int,Int>? {
  val parts=value?.trim()?.split('x')?.mapNotNull{it.toIntOrNull()}?:return null
  return if(parts.size==2&&parts[0] in 64..8192&&parts[1] in 64..8192)parts[0] to parts[1] else null
 }
 internal fun systemProperty(name:String):String?=runCatching{
  Class.forName("android.os.SystemProperties").getMethod("get",String::class.java).invoke(null,name) as? String
 }.getOrNull()?.takeIf{it.isNotBlank()}

 @Suppress("DEPRECATION")
 private fun screenHdr10(display:Display)=display.hdrCapabilities?.supportedHdrTypes?.contains(Display.HdrCapabilities.HDR_TYPE_HDR10)==true

 private val HDR10=mapOf(
  "hevc" to setOf(MediaCodecInfo.CodecProfileLevel.HEVCProfileMain10HDR10,MediaCodecInfo.CodecProfileLevel.HEVCProfileMain10HDR10Plus),
  "av1" to setOf(MediaCodecInfo.CodecProfileLevel.AV1ProfileMain10HDR10,MediaCodecInfo.CodecProfileLevel.AV1ProfileMain10HDR10Plus))

 internal fun hardware(info:MediaCodecInfo)=if(android.os.Build.VERSION.SDK_INT>=29)info.isHardwareAccelerated
  else !listOf("OMX.google.","c2.android.","c2.google.").any{info.name.startsWith(it)}

 /** Decoders do not change while the process runs; a throw leaves it unset, so the next call retries. */
 private val decoderFacts by lazy{decoders()}
 private fun decoders():List<DecoderFacts> =
  MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.filter{!it.isEncoder}.flatMap{info->
   MIMES.mapNotNull{(codec,mime)->
    if(info.supportedTypes.none{it.equals(mime,true)})null else runCatching{
     val caps=info.getCapabilitiesForType(mime)
     val video=checkNotNull(caps.videoCapabilities)
     val supports={w:Int,h:Int,fps:Int->runCatching{video.areSizeAndRateSupported(w,h,fps.toDouble())}.getOrDefault(false)}
     // The size and rate the performance points allow: areSizeAndRateSupported already weighs them.
     val max=REPORT_SIZES.firstOrNull{(w,h)->supports(w,h,30)}?.let{(w,h)->Triple(w,h,REPORT_RATES.firstOrNull{supports(w,h,it)}?:30)}
     DecoderFacts(codec,hardware(info),caps.profileLevels.any{it.profile in HDR10[codec].orEmpty()},max,chroma444(caps.colorFormats),supports)
    }.getOrNull()
   }
  }
}
