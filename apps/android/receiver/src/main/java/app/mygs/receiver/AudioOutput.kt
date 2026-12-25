package app.mygs.receiver

import android.content.Context
import android.media.AudioDeviceInfo
import android.media.AudioFormat
import android.media.AudioManager

/** The sound a stream reply negotiated: 2, 6 (5.1) or 8 (7.1) channels of S16 PCM in WAVE order, or a Dolby bitstream the output passes through. */
data class AudioStream(val channels:Int=2,val codec:String="opus"){
 init{require(channels in LAYOUTS&&codec in CODECS){"Unsupported audio stream"}}
 val bitstream:Boolean get()=codec=="ac3"||codec=="eac3"
 /** Bytes the output takes as one unit: an S16 frame of every channel; a bitstream is a plain byte stream. */
 val frameBytes:Int get()=if(bitstream)1 else channels*2
 /** Android's 5.1 and 7.1 masks are in WAVE order (FL FR FC LFE BL BR, then SL SR); a bitstream is 5.1. */
 val channelMask:Int get()=when{bitstream||channels==6->AudioFormat.CHANNEL_OUT_5POINT1;channels==8->AudioFormat.CHANNEL_OUT_7POINT1_SURROUND;else->AudioFormat.CHANNEL_OUT_STEREO}
 val encoding:Int get()=when(codec){"ac3"->AudioFormat.ENCODING_AC3;"eac3"->AudioFormat.ENCODING_E_AC3;else->AudioFormat.ENCODING_PCM_16BIT}
 /** Bytes that hold [frames] of PCM, or [BITSTREAM_QUEUE] for a bitstream. */
 fun queueBytes(frames:Int):Int=if(bitstream)BITSTREAM_QUEUE else frames*frameBytes
 companion object {
  val LAYOUTS=listOf(2,6,8)
  val CODECS=listOf("opus","raw_pcm","ac3","eac3")
  /** Four of the largest sync frames: 128 ms, as the PCM queue's 100 ms age limit. */
  const val BITSTREAM_QUEUE=16384
  /** A reply without the fields is stereo PCM, as an older host sends. */
  internal fun fromReply(reply:org.json.JSONObject)=AudioStream(reply.optInt("audio_channels",2),if(reply.isNull("audio_codec"))"raw_pcm" else reply.getString("audio_codec"))
 }
}

/** One wired sound output: the PCM channel counts and the encodings it reports. */
data class OutputFacts(val channelCounts:List<Int>,val encodings:List<Int>)

object AudioOutputs {
 /**
  * What to ask a host for. [wanted] is the owner's Sound layout (2, 6 or 8), cut to the widest PCM layout an output
  * plays; null is stereo. With [dolby] chosen, the bitstreams an output passes through, only when none plays multichannel PCM.
  */
 fun request(outputs:List<OutputFacts>,wanted:Int,dolby:Boolean):Pair<Int?,List<String>> {
  val pcm=outputs.flatMap{it.channelCounts}.maxOrNull()?:2
  val channels=when{wanted>=8&&pcm>=8->8;wanted>=6&&pcm>=6->6;else->null}
  val passthrough=if(dolby&&pcm<6)listOf("ac3" to AudioFormat.ENCODING_AC3,"eac3" to AudioFormat.ENCODING_E_AC3).filter{(_,encoding)->outputs.any{encoding in it.encodings}}.map{it.first} else emptyList()
  return channels to passthrough
 }
 /** HDMI (also ARC and eARC) and digital line outputs; a speaker or headset stays stereo. */
 fun read(context:Context):List<OutputFacts> {
  val manager=context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager?:return emptyList()
  return manager.getDevices(AudioManager.GET_DEVICES_OUTPUTS).filter{it.type in WIRED}.map{OutputFacts(it.channelCounts.toList(),it.encodings.toList())}
 }
 // TYPE_HDMI_EARC is 29 (API 31).
 private val WIRED=setOf(AudioDeviceInfo.TYPE_HDMI,AudioDeviceInfo.TYPE_HDMI_ARC,29,AudioDeviceInfo.TYPE_LINE_DIGITAL)
}
