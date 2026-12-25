package app.mygs.core.stream

import app.mygs.receiver.StreamPreferences
import org.json.JSONObject

/** A stream test run asked for by an outside test driver (only in builds with test hooks). */
data class MatrixRequest(
 val token:String,val game:String,val width:Int,val height:Int,val fps:Int,val duration:Int,
 val preferences:StreamPreferences,
 /** A real library game instead of the test scene. */
 val anyGame:Boolean=false,
 /** Saved settings the player reads itself (latency, frame_pacing, match_refresh, decoder_operating_rate), set for the run only. */
 val saved:Map<String,String> =emptyMap(),
 /** `media_encryption` for the playing display, which Settings on Android does not carry: "on" or "off"; null is auto. */
 val mediaEncryption:String?=null,
){
 fun matches(facts:StreamFacts)=facts.codec==preferences.codec.wire&&facts.width==width&&facts.height==height&&facts.fps==fps&&facts.hdr==preferences.hdr

 companion object {
  fun parse(text:String):MatrixRequest {
   require(text.length<=4096)
   val json=JSONObject(text)
   fun number(key:String,range:IntRange)=(json.get(key) as? Int)?.also{require(it in range)}?:error("Invalid number")
   fun choice(key:String,vararg choices:String)=json.getString(key).also{require(it in choices)}
   fun enabled(key:String)=choice(key,"on","off")=="on"
   fun optional(key:String,vararg choices:String)=if(json.has(key)&&!json.isNull(key))choice(key,*choices) else null
   val saved=listOf("latency" to arrayOf("low","balanced","quality"),"frame_pacing" to arrayOf("auto","off"),
    "match_refresh" to arrayOf("on","off"),"decoder_operating_rate" to arrayOf("on","off"))
    .mapNotNull{(key,choices)->optional(key,*choices)?.let{key to it}}.toMap()
   val token=json.getString("token").also{require(it.matches(Regex("[0-9a-f]{32}")))}
   val game=json.getString("game").also{require(it.matches(Regex("[0-9a-f]{64}")))}
   val width=number("width",320..7680)
   val height=number("height",180..4320)
   require(width%2==0&&height%2==0)
   val codec=StreamPreferences.Codec.entries.firstOrNull{it.wire==json.getString("codec")}?:error("Invalid codec")
   return MatrixRequest(token,game,width,height,number("fps",30..240),number("duration",1..1800),
    StreamPreferences(codec=codec,hdr=optional("hdr","on","off")=="on",audioCodec="opus",
     fecScheme=optional("fec_scheme","auto","xor").takeIf{it=="xor"},earlyLoss=optional("early_loss","on","off")?.let{it=="on"},
     packetSize=optional("packet_size","standard","auto","1100","1000"),
     bitrateKbps=if(json.isNull("bitrate_mbps"))null else number("bitrate_mbps",1..360)*1000,
     fec=choice("fec","adaptive","on","off")!="off",fecAdaptive=json.getString("fec")=="adaptive",videoTransport=choice("video_transport","udp","quic"),
     lossRecovery=choice("loss_recovery","request","wait"),lateWindowMs=number("late_window",20..200),
     frameCap=choice("frame_cap","single","off"),pacing=enabled("pacing"))).copy(anyGame=json.optBoolean("any_game"),saved=saved,mediaEncryption=optional("media_encryption","on","off"))
  }
 }
}
