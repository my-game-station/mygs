package app.mygs.receiver

/** The owner's stream choices. Null caps and bitrate mean automatic. */
data class StreamPreferences(
 val codec:Codec=Codec.AUTO,
 val maxHeight:Int?=null,
 val maxFps:Int?=null,
 val bitrateKbps:Int?=null,
 /** streaming.max_bitrate: the most Mbps Automatic bitrate may use here; null leaves it to the host. */
 val maxBitrateMbps:Int?=null,
 val hdr:Boolean=true,
 /** Wanted audio codec, "opus" or "raw_pcm"; null keeps the host's. */
 val audioCodec:String?=null,
 /** streaming.audio_channels: 2, 6 (5.1) or 8 (7.1), asked only of an output that plays it. */
 val audioChannels:Int=2,
 /** streaming.audio_codec is Dolby: ask for AC3 or E-AC3 where the output passes it through and plays no multichannel PCM. */
 val dolby:Boolean=false,
 /** Forward error correction is on by default; null keeps the host's. */
 val fec:Boolean?=true,
 val fecAdaptive:Boolean=false,
 /** "xor" keeps the XOR parity; null asks for Reed-Solomon where the host offers it. */
 val fecScheme:String?=null,
 val videoTransport:String?=null,
 val lossRecovery:String?=null,
 val lateWindowMs:Int?=null,
 val earlyLoss:Boolean?=null,
 /** streaming.audio_fec; null is On. */
 val audioFec:Boolean?=null,
 val frameCap:String?=null,
 val pacing:Boolean?=null,
 val gameMode:Boolean?=null,
 /** Ask for 0.1 Hz under a rate equal to the screen refresh; set only when the host takes fractional rates. */
 val driftGuard:Boolean=false,
 /** Ask for ten-bit SDR (needs a Main 10 or AV1 10-bit decoder) and for full-range SDR; the host answers only if it lists them. */
 val tenBitSdr:Boolean=false,
 val fullRange:Boolean=false,
 /** streaming.chroma is 4:4:4: list the codecs whose decoder reports 4:4:4. */
 val chroma444:Boolean=false,
 /** streaming.audio; off asks a host that takes it for no sound. */
 val audio:Boolean=true,
 /** streaming.audio_frame: 5 or 10 ms Opus frames. */
 val audioFrameMs:Int=5,
 /** streaming.packet_size: "standard", "auto" or a smaller size in bytes; null is standard. */
 val packetSize:String?=null,
){
 enum class Codec(val wire:String?){AUTO(null),H264("h264"),HEVC("hevc"),AV1("av1")}
 init{
  require(maxHeight==null||maxHeight in HEIGHTS){"Resolution cap must be one of $HEIGHTS"}
  require(maxFps==null||maxFps in FPS){"Frame rate cap must be $FPS"}
  require(bitrateKbps==null||bitrateKbps in 1000..360_000){"Bitrate must be 1000..360000 kbps"}
  require(maxBitrateMbps==null||maxBitrateMbps in 1..360){"Maximum bitrate must be 1..360 Mbps"}
  require(audioCodec==null||audioCodec in AUDIO_CODECS){"Audio codec must be one of $AUDIO_CODECS"}
  require(audioChannels in AudioStream.LAYOUTS){"Sound layout must be one of ${AudioStream.LAYOUTS}"}
  require(audioFrameMs==5||audioFrameMs==10){"Audio packet length must be 5 or 10 ms"}
 }
 companion object {
  val HEIGHTS=listOf(480,540,720,1080,1440,2160)
  /** Any whole rate the native bridge takes: a typed or Display refresh rate need not be a listed one. */
  val FPS=30..240
  val AUDIO_CODECS=listOf("opus","raw_pcm")
 }
}

/** What this device can play, for a settings screen. [hdrUnavailable] is null when HDR works. */
data class DecodeSupport(
 val codecs:List<String>,
 val maxWidth:Int,
 val maxHeight:Int,
 val maxFps:Int,
 val hdr:Boolean,
 val hdrUnavailable:String?,
 /** A decoder here reports 4:4:4 chroma. */
 val chroma444:Boolean=false,
)

/** The video a stream reply negotiated. */
data class VideoStream(val codec:String,val width:Int,val height:Int,val fps:Int,val hdr:Boolean,val hdrStatic:HdrStatic?=null,val tenBit:Boolean=false,val fullRange:Boolean=false){
 init{require(codec in CODECS&&width in 64..8192&&height in 64..8192&&fps in 1..240&&!(hdr&&codec=="h264")){"Unsupported video stream"}}
 val mime:String get()=when(codec){"hevc"->"video/hevc";"av1"->"video/av01";else->"video/avc"}
 companion object {
  val CODECS=listOf("h264","hevc","av1")
  internal fun fromReply(video:org.json.JSONObject,hdrStatic:HdrStatic?=null)=VideoStream(video.optString("codec","h264"),video.getInt("width"),video.getInt("height"),video.optInt("fps",30),video.optBoolean("hdr",false),hdrStatic,video.optBoolean("ten_bit",false),video.optBoolean("full_range",false))
 }
}

/** The host's HDR10 metadata (`hdr_metadata` in the stream reply): chromaticity in 0.00002 steps, luminance in 0.0001 cd/m2, MaxCLL and MaxFALL in cd/m2. */
data class HdrStatic(val chromaticity:List<Int>,val maxLuminance:Long,val minLuminance:Long,val maxCll:Int,val maxFall:Int){
 /** The CTA-861.3 Type 1 descriptor MediaFormat.KEY_HDR_STATIC_INFO takes: little-endian R, G, B, white x/y, then peak in cd/m2, minimum, MaxCLL, MaxFALL. */
 fun descriptor():java.nio.ByteBuffer{
  val out=java.nio.ByteBuffer.allocate(25).order(java.nio.ByteOrder.LITTLE_ENDIAN).put(0)
  for(value in chromaticity+listOf((maxLuminance/10000).toInt(),minLuminance.coerceAtMost(65535).toInt(),maxCll,maxFall))out.putShort(value.coerceIn(0,65535).toShort())
  out.flip();return out
 }
 companion object {
  /** Null for a reply without the field or with a malformed one: the stream then plays as before. */
  internal fun fromReply(metadata:org.json.JSONObject?):HdrStatic?=metadata?.let{m->runCatching{
   val primaries=m.getJSONArray("primaries");val white=m.getJSONArray("white_point")
   val points=(0 until 3).map{primaries.getJSONArray(it)}+white
   HdrStatic(points.flatMap{listOf(it.getInt(0),it.getInt(1))},m.getLong("max_luminance"),m.getLong("min_luminance"),m.getInt("max_cll"),m.getInt("max_fall"))
  }.getOrNull()}
 }
}

/**
 * Streams the decoder could not keep alive (it had to be recreated, or gave up), counted across
 * launches so the next stream starts safer: from one, no vendor low-latency keys; from two, the
 * stream is also capped to [SAFE_MODE]. A long healthy stream clears it.
 */
class DecoderHealth internal constructor(private val read:()->Int,private val write:(Int)->Unit){
 val crashes get()=read()
 fun crashed()=write(minOf(read()+1,MAX))
 fun healthy(){if(read()!=0)write(0)}
 val plainConfig get()=crashes>=1
 val safeMode get()=crashes>=2
 companion object {
  private const val MAX=9
  /** Width, height and rate a stream is capped to after repeated decoder crashes. */
  val SAFE_MODE=Triple(1920,1080,60)
  /** Not kept until [attach]: a stream before it starts with no history. */
  @Volatile var current=DecoderHealth({0},{});private set
  fun attach(context:android.content.Context){
   if(current.persisted)return
   val prefs=context.applicationContext.getSharedPreferences("mygs_decoder_health",android.content.Context.MODE_PRIVATE)
   current=DecoderHealth({prefs.getInt("crashes",0)},{prefs.edit().putInt("crashes",it).apply()}).also{it.persisted=true}
  }
 }
 private var persisted=false
}
