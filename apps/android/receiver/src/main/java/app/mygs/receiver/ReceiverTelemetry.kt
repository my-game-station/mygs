package app.mygs.receiver

/** Snapshot of measured receiver counters; null means no measurement is available. */
data class ReceiverTelemetry(
 val renderedFrames:Long,
 val droppedFrames:Long,
 val bitrateBitsPerSecond:Long?,
 val queuedBytes:Long,
 val audioUnderflows:Long,
 val decoderResets:Long,
 val decoderInputUnavailable:Long,
 val gatedVideoFrames:Long,
 val transportLatencyMs:Long?,
 /** The negotiated video, null before a stream reply. */
 val video:VideoStream?=null,
 /** Means over the last second in microseconds, null when no frame was measured: from a frame
  * reaching the decoder queue to its decoded output, and to Android's frame-rendered
  * notification. Neither is input latency, and the notification is not panel scanout. */
 val decodeUs:Long?=null,
 val receiveToPresentUs:Long?=null,
 val decodedFrames:Long=0,
 val freezes:Long=0,
 val lastFreezeMs:Long=0,
 val rendererDroppedFrames:Long=0,
 /** 1% low frame rate and longest frame time in ms over the recent render timestamps; null until enough frames. */
 val lowFps:Double?=null,
 val worstFrameMs:Double?=null,
 /** The video decoder in use, and whether it is a software one; null before one is made. */
 val decoder:String?=null,
 val decoderSoftware:Boolean=false
)

/** drops is the session's drop log, for advice that lines drops up with link conditions. */
data class StreamStats(val generation:Long,val network:org.json.JSONObject,val video:ReceiverTelemetry,val drops:DropLog?=null)

/** Why the receiver lost a video frame. logName is the stream log's cause, shared with the native
 * receiver; byPts means the id is a presentation timestamp in microseconds, else a transport frame id. */
enum class DropCause(val logName:String,val byPts:Boolean){
 PACKET_LOSS("packet_loss",false),EARLY_LOSS("early_loss",false),WINDOW_FULL("window_full",false),LATE("late",false),
 QUEUE_OVERFLOW("queue_overflow",true),KEYFRAME_WAIT("keyframe_wait",true),
 /** Decoded behind a newer frame, or never decoded before a newer frame was shown. */
 DECODER_STALL("decoder_stall",true),
 /** Handed to the surface, then replaced by a newer frame before a refresh showed it. */
 SUPERSEDED("superseded",true),
 /** A frame id far ahead of a stream that still flows, refused as stray or spoofed. */
 STRAY("stray",false);
 companion object{fun named(name:String)=entries.firstOrNull{it.logName==name}}
}

/** Milliseconds with microseconds of a System.nanoTime() reading: the stream log's diagnostic clock. */
fun atMs(timeNs:Long)="${timeNs/1_000_000}.${(timeNs/1000%1000).toString().padStart(3,'0')}"

/** One lost frame; timeNs is on System.nanoTime(). */
data class DropEvent(val timeNs:Long,val cause:DropCause,val id:Long){
 fun line()="drop atMs=${atMs(timeNs)} cause=${cause.logName} ${if(cause.byPts)"ptsUs" else "frame"}=$id"
}

/** Bounded drop history of one session. The receiver worker records; any thread reads it, for the
 * Wi-Fi recorder, pause detector, correlation report and end summary. */
class DropLog(private val capacity:Int=512){
 private val events=ArrayDeque<DropEvent>()
 private val unlogged=ArrayList<DropEvent>()
 private val totals=LongArray(DropCause.entries.size)
 private var unloggedLost=0L
 /** Events the bounded history or the native ring no longer holds. */
 var overwritten=0L;private set
 init{require(capacity>0)}
 @Synchronized fun record(event:DropEvent){
  totals[event.cause.ordinal]++
  if(events.size>=capacity){events.removeFirst();overwritten++}
  events.addLast(event)
  if(unlogged.size<capacity)unlogged.add(event)else unloggedLost++
 }
 /** Takes the native drops out of a metrics object; each age is measured back from nowNs. */
 fun recordNative(metrics:org.json.JSONObject,nowNs:Long){
  val drops=metrics.remove("drops") as? org.json.JSONObject?:return
  synchronized(this){overwritten+=drops.optLong("overwritten")}
  val list=drops.optJSONArray("events")?:return
  for(i in 0 until list.length()){
   val event=list.optJSONObject(i)?:continue
   val cause=DropCause.named(event.optString("cause"))?:continue
   record(DropEvent(nowNs-event.optLong("age_us")*1000,cause,event.optLong("id")))
  }
 }
 /** The held events at or after sinceNs, oldest first. */
 @Synchronized fun recent(sinceNs:Long=Long.MIN_VALUE):List<DropEvent> =events.filter{it.timeNs>=sinceNs}.sortedBy{it.timeNs}
 /** Every drop of the session by cause, including ones no longer held. */
 @Synchronized fun totals():Map<DropCause,Long> =DropCause.entries.associateWith{totals[it.ordinal]}
 /** Stream log lines for the drops since the last call, native and decoder merged in time order. */
 @Synchronized fun takeLines():List<String> {
  val lines=unlogged.sortedBy{it.timeNs}.map{it.line()}.toMutableList()
  if(unloggedLost>0)lines.add("drop unlogged=$unloggedLost")
  unlogged.clear();unloggedLost=0
  return lines
 }
}
