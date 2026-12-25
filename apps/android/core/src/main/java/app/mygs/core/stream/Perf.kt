package app.mygs.core.stream

import app.mygs.receiver.ReceiverTelemetry
import org.json.JSONObject
import java.util.Locale
import app.mygs.core.settings.*

/** Where the bar sits. [id] is what Settings saves. */
enum class BarPosition(val id:String,val label:String){
 TOP_CENTRE("top_centre","Top centre"),
 TOP_LEFT("top_left","Top left"),
 TOP_RIGHT("top_right","Top right"),
 BOTTOM_CENTRE("bottom_centre","Bottom centre"),
 BOTTOM_LEFT("bottom_left","Bottom left"),
 BOTTOM_RIGHT("bottom_right","Bottom right");
 companion object {
  const val OFF="off"
  /** An unknown saved value is the default: top centre. */
  fun of(id:String)=entries.firstOrNull{it.id==id}?:TOP_CENTRE
  /** The six places, as Settings offers them under its switch. */
  val PLACES=entries.map{Choice(it.id,it.label)}
  /** Off, then the six places: the overlay's one list sets both the switch and the place. */
  val CHOICES=listOf(Choice(OFF,"Off"))+PLACES
  fun choice(shown:Boolean,id:String)=if(shown)of(id).id else OFF
 }
}

/**
 * The stream over the last second. Null is not measured. The two times are the receiver's own:
 * from a frame reaching the decoder to its decoded output, and to Android's notice that it was
 * drawn. Neither is input latency.
 */
data class PerfSample(
 val fps:Int?=null,val mbps:Double?=null,val decodeMs:Double?=null,val presentMs:Double?=null,
 /** Frames dropped and stream gaps in this second, then since the stream began. */
 val dropped:Long=0,val gaps:Long=0,val droppedTotal:Long=0,val gapsTotal:Long=0,
 /** The transport's latency; null until the receiver reports it. */
 val latencyMs:Double?=null,
 /** The video decoder in use and whether it is a software one; null before one is made. */
 val decoder:String?=null,val decoderSoftware:Boolean=false,
 /** 1% low frame rate and longest frame time over the recent frames; null until measured. */
 val lowFps:Double?=null,val worstFrameMs:Double?=null,
 /** Host capture and encode times and the connection's round trip; null when not reported. */
 val captureMs:Double?=null,val hostMs:Double?=null,val rttMs:Double?=null,
 /** The host's UDP media port is blocked and media takes the slower path. */
 val udpBlocked:Boolean=false,
)

/** The change between two readings [elapsedMs] apart; the first reading, or one long after the last (sampling paused while nothing showed), has no rates. */
fun perfSample(last:ReceiverTelemetry?,now:ReceiverTelemetry,elapsedMs:Long):PerfSample {
 val before=last?.takeIf{elapsedMs<=STALE_MS}
 fun since(pick:(ReceiverTelemetry)->Long)=if(before==null)0L else (pick(now)-pick(before)).coerceAtLeast(0)
 return PerfSample(
  fps=if(before==null||elapsedMs<=0)null else (since{it.renderedFrames}*1000.0/elapsedMs+0.5).toInt(),
  mbps=now.bitrateBitsPerSecond?.let{it/1_000_000.0},
  decodeMs=now.decodeUs?.let{it/1000.0},presentMs=now.receiveToPresentUs?.let{it/1000.0},
  dropped=since{it.droppedFrames},gaps=since{it.decoderResets},droppedTotal=now.droppedFrames,gapsTotal=now.decoderResets,
  latencyMs=now.transportLatencyMs?.toDouble(),decoder=now.decoder,decoderSoftware=now.decoderSoftware,lowFps=now.lowFps,worstFrameMs=now.worstFrameMs)
}
/** Sampling runs once a second; a reading further apart than this spans a pause. */
private const val STALE_MS=2500L

/**
 * The host's own figures (`/mygs/v1/host/metrics`, host_daemon/metrics.rs). Null is not
 * reported: no sensor, or a GPU the host cannot read.
 */
data class HostStats(
 val cpuPct:Double?=null,val cpuTemp:Double?=null,val cpuName:String="",
 val gpuPct:Double?=null,val gpuTemp:Double?=null,val gpuName:String="",val vramUsedMb:Long?=null,val vramTotalMb:Long?=null,
 val ramUsedMb:Long?=null,val ramTotalMb:Long?=null,
 /** The game's own frame rate on the host, when its emulator or worker reports it. */
 val gameFps:Double?=null,
)
fun hostStats(j:JSONObject):HostStats {
 fun JSONObject?.num(k:String)=(this?.opt(k) as? Number)?.toDouble()
 fun JSONObject?.text(k:String)=this?.optString(k).orEmpty()
 val cpu=j.optJSONObject("cpu");val gpu=j.optJSONObject("gpu");val ram=j.optJSONObject("ram")
 return HostStats(cpu.num("usage_pct"),cpu.num("temp_c"),cpu.text("name"),gpu.num("usage_pct"),gpu.num("temp_c"),gpu.text("name"),
  gpu.num("vram_used_mb")?.toLong(),gpu.num("vram_total_mb")?.toLong(),ram.num("used_mb")?.toLong(),ram.num("total_mb")?.toLong(),
  j.optJSONObject("game")?.optJSONObject("fps").num("current"))
}

/** How a figure reads: fine, worth a look, or bad. */
enum class Level{OK,WARN,BAD}
/** What a figure measures; its kind gives the label's colour. */
enum class Kind{FPS,NET,CPU,GPU,RAM,TIME,LOSS,PHONE}
/** One figure of the bar or the Stats tab: a coloured [label], then [value] in the colour of its [level]. */
data class PerfItem(val kind:Kind,val label:String,val value:String,val level:Level=Level.OK)

fun codecName(codec:String)=ClientSettings.CODECS.firstOrNull{it.value==codec}?.label?:codec
private fun one(v:Double)=String.format(Locale.US,"%.1f",v)
fun ms(v:Double?)=v?.let{"${if(it<10)one(it) else (it+0.5).toInt().toString()} ms"}
fun mbps(v:Double?)=v?.let{"${one(it)} Mbps"}
fun picture(f:StreamFacts)=listOfNotNull("${f.width}×${f.height}","${f.fps} fps",codecName(f.codec),if(f.hdr)"HDR" else null).joinToString(" · ")
fun pct(v:Double)="${(v+0.5).toInt()}%"
fun temp(v:Double)="${(v+0.5).toInt()}°C"
/** Used of total, in GB: "12.3/32 GB". */
fun gb(usedMb:Long,totalMb:Long?)=one(usedMb/1024.0)+(totalMb?.let{"/${(it/1024.0+0.5).toInt()}"}?:"")+" GB"

/** Frames well under the stream's rate are a stutter you see; under half, a bad one. */
fun fpsLevel(fps:Int,target:Int?)=when{target==null||target<=0->Level.OK;fps<target*0.5->Level.BAD;fps<target*0.85->Level.WARN;else->Level.OK}
/** "42 fps, worst 38 ms": the 1% low and the longest frame; null until measured. */
fun lowText(low:Double?,worstMs:Double?)=low?.let{"${(it+0.5).toInt()} fps"+(worstMs?.let{w->", worst ${(w+0.5).toInt()} ms"}?:"")}
/** A CPU or GPU this hot may throttle. */
fun tempLevel(c:Double?)=when{c==null->Level.OK;c>=90->Level.BAD;c>=80->Level.WARN;else->Level.OK}
fun ramLevel(used:Long,total:Long?)=when{total==null||total<=0->Level.OK;used>=total*0.97->Level.BAD;used>=total*0.9->Level.WARN;else->Level.OK}
/** Receive to present this long is felt. It is not input latency. */
fun timeLevel(msValue:Double)=when{msValue>=80->Level.BAD;msValue>=40->Level.WARN;else->Level.OK}

/** Usage and temperature as one value ("23% 54°C"); null when neither is reported. */
private fun load(p:Double?,c:Double?)=listOfNotNull(p?.let(::pct),c?.let(::temp)).joinToString(" ").ifEmpty{null}

/** The bar's figures in reading order; one with no value is left out, drops and gaps only when there are some. */
fun perfItems(f:StreamFacts?,s:PerfSample?,h:HostStats?):List<PerfItem> =listOfNotNull(
 s?.fps?.let{PerfItem(Kind.FPS,"FPS","$it",fpsLevel(it,f?.fps))},
 s?.lowFps?.let{PerfItem(Kind.FPS,"1% LOW","${(it+0.5).toInt()}",fpsLevel((it+0.5).toInt(),f?.fps))},
 mbps(s?.mbps)?.let{PerfItem(Kind.NET,"NET",it)},
 load(h?.cpuPct,h?.cpuTemp)?.let{PerfItem(Kind.CPU,"CPU",it,tempLevel(h?.cpuTemp))},
 load(h?.gpuPct,h?.gpuTemp)?.let{PerfItem(Kind.GPU,"GPU",it,tempLevel(h?.gpuTemp))},
 h?.ramUsedMb?.let{PerfItem(Kind.RAM,"RAM",gb(it,h.ramTotalMb),ramLevel(it,h.ramTotalMb))},
 s?.captureMs?.let{PerfItem(Kind.TIME,"CAPTURE",ms(it)!!)},
 s?.hostMs?.let{PerfItem(Kind.TIME,"ENCODE",ms(it)!!)},
 s?.rttMs?.let{PerfItem(Kind.TIME,"RTT",ms(it)!!)},
 s?.presentMs?.let{PerfItem(Kind.TIME,"PRESENT",ms(it)!!,timeLevel(it))},
 s?.dropped?.takeIf{it>0}?.let{PerfItem(Kind.LOSS,"DROPPED","$it",Level.WARN)},
 s?.gaps?.takeIf{it>0}?.let{PerfItem(Kind.LOSS,"GAPS","$it",Level.WARN)},
)

/** The stream's figures in the Stats tab; one not measured is left out. Totals since the stream began, marked while they still grow. */
fun streamFigures(f:StreamFacts?,s:PerfSample?,h:HostStats?):List<PerfItem> =listOfNotNull(
 s?.fps?.let{PerfItem(Kind.FPS,"Frame rate","$it fps",fpsLevel(it,f?.fps))},
 lowText(s?.lowFps,s?.worstFrameMs)?.let{PerfItem(Kind.FPS,"1% low",it,fpsLevel((s?.lowFps!!+0.5).toInt(),f?.fps))},
 h?.gameFps?.let{PerfItem(Kind.FPS,"Game on host","${(it+0.5).toInt()} fps",fpsLevel((it+0.5).toInt(),f?.fps))},
 mbps(s?.mbps)?.let{PerfItem(Kind.NET,"Bitrate",it)},
 s?.takeIf{it.udpBlocked}?.let{PerfItem(Kind.NET,"Media path",UDP_BLOCKED_TEXT,Level.WARN)},
 s?.captureMs?.let{PerfItem(Kind.TIME,"Capture",ms(it)!!)},
 s?.hostMs?.let{PerfItem(Kind.TIME,"Encode",ms(it)!!)},
 s?.rttMs?.let{PerfItem(Kind.TIME,"Network round trip",ms(it)!!)},
 s?.decodeMs?.let{PerfItem(Kind.TIME,"Decode",ms(it)!!)},
 s?.decoder?.let{PerfItem(Kind.TIME,"Decoder",if(s.decoderSoftware)"$it (software)" else it,if(s.decoderSoftware)Level.WARN else Level.OK)},
 s?.presentMs?.let{PerfItem(Kind.TIME,"Receive to present",ms(it)!!,timeLevel(it))},
 s?.let{PerfItem(Kind.LOSS,"Dropped frames","${it.droppedTotal}",if(it.dropped>0)Level.WARN else Level.OK)},
 s?.let{PerfItem(Kind.LOSS,"Stream gaps","${it.gapsTotal}",if(it.gaps>0)Level.WARN else Level.OK)},
)

/** "12 min", "1 h 5 min". */
fun playTime(ms:Long)=(ms/60_000).let{m->if(m>=60)"${m/60} h ${m%60} min" else "$m min"}

/**
 * The overlay's Info facts, one line each, in reading order; one not known is left out. [link] is this device's
 * network as the app reads it ("Wi-Fi", "Wired") and [transport] the video's path ("UDP", "QUIC"); [freezes] counts
 * the picture's freezes and [playedMs] the time since this stream began; [batteries] is each playing controller's
 * charge in percent. Between them sit the stream's own figures ([streamFigures]).
 */
fun infoFacts(host:String,link:String?,transport:String?,f:StreamFacts?,s:PerfSample?,h:HostStats?,freezes:Long?,playedMs:Long?,batteries:List<Int>):List<PerfItem> =listOfNotNull(
 host.takeIf{it.isNotEmpty()}?.let{PerfItem(Kind.NET,"Host",it)},
 listOfNotNull(link,transport).takeIf{it.isNotEmpty()}?.let{PerfItem(Kind.NET,"Link",it.joinToString(" · "))},
 f?.let{PerfItem(Kind.FPS,"Picture",picture(it))},
)+streamFigures(f,s,h)+listOfNotNull(
 freezes?.let{PerfItem(Kind.LOSS,"Freezes","$it")},
 playedMs?.let{PerfItem(Kind.TIME,"Play time",playTime(it))},
)+batteries.mapIndexed{i,p->PerfItem(Kind.PHONE,if(batteries.size==1)"Controller battery" else "Controller ${i+1} battery","$p%",if(p<=10)Level.BAD else if(p<=20)Level.WARN else Level.OK)}+listOfNotNull(
 load(h?.cpuPct,h?.cpuTemp)?.let{PerfItem(Kind.CPU,"Host CPU",it,tempLevel(h?.cpuTemp))},
 load(h?.gpuPct,h?.gpuTemp)?.let{PerfItem(Kind.GPU,"Host GPU",it,tempLevel(h?.gpuTemp))},
 h?.ramUsedMb?.let{PerfItem(Kind.RAM,"Host RAM",gb(it,h.ramTotalMb),ramLevel(it,h.ramTotalMb))},
)

/** A phone battery this low or this hot is worth a look; hotter, the phone throttles. */
private fun batteryLevel(pct:Int?,c:Double?)=when{(c?:0.0)>=45||(pct?:100)<=10->Level.BAD;(c?:0.0)>=40||(pct?:100)<=20->Level.WARN;else->Level.OK}
/**
 * The phone's own battery charge and temperature, one figure after the TV's on the phone's bar; null when neither is known.
 * The phone's Stats tab shows battery and temperature with this same item.
 */
fun phoneItem(batteryPct:Int?,batteryTemp:Double?)=listOfNotNull(batteryPct?.let{"$it%"},batteryTemp?.let(::temp)).joinToString(" ").ifEmpty{null}
 ?.let{PerfItem(Kind.PHONE,"PHONE",it,batteryLevel(batteryPct,batteryTemp))}
