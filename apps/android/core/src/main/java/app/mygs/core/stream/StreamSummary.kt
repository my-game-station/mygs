package app.mygs.core.stream

import app.mygs.receiver.DropCause
import app.mygs.receiver.ReceiverTelemetry
import java.util.Locale
import org.json.JSONObject

/**
 * One line on how a stream went, for the game page after it ends and the stream log: freezes, dropped frames by
 * cause, late frames, loss, FEC repairs, decode time and the available latency figures. Null when no frame played.
 * [network] is the native receiver's stats (session totals); decode and latency are the last second's means.
 */
fun streamSummary(video:ReceiverTelemetry,network:JSONObject?,drops:Map<DropCause,Long>):String? {
 if(video.renderedFrames<=0)return null
 fun num(k:String)=network?.optDouble(k)?.takeIf{it.isFinite()}
 fun ms(v:Double)=String.format(Locale.ROOT,"%.1f ms",v)
 val dropped=(network?.optLong("dropped_frames")?:0)+video.droppedFrames+video.rendererDroppedFrames+video.gatedVideoFrames
 val causes=drops.filterValues{it>0}.entries.joinToString(", "){"${causeWord(it.key)} ${it.value}"}
 return listOfNotNull(
  "Freezes ${video.freezes}",
  "dropped $dropped"+if(causes.isEmpty())"" else " ($causes)",
  network?.optLong("late_frames")?.takeIf{it>0}?.let{"late $it"},
  num("total_loss_percent")?.takeIf{it>0}?.let{String.format(Locale.ROOT,"loss %.2f%%",it)},
  network?.optLong("repaired_frames")?.takeIf{it>0}?.let{"FEC repairs $it"},
  video.decodeUs?.let{"decode ${ms(it/1000.0)}"},
  num("capture_ms")?.let{"capture ${ms(it)}"},
  num("host_ms")?.let{"encode ${ms(it)}"},
  num("rtt_ms")?.let{"RTT ${ms(it)}"},
  UDP_BLOCKED_TEXT.takeIf{udpBlocked(network)},
 ).joinToString(" · ")
}

/** What shows for the host's notice that its UDP media port is blocked; mss-transport's UDP_BLOCKED_TEXT. */
const val UDP_BLOCKED_TEXT="UDP media port blocked, using the slower path"
/** Whether the native receiver's stats carry that notice. */
fun udpBlocked(network:JSONObject?)=network?.optBoolean("udp_blocked")==true

private fun causeWord(c:DropCause)=when(c){
 DropCause.PACKET_LOSS->"loss";DropCause.EARLY_LOSS->"early loss";DropCause.WINDOW_FULL->"window full";DropCause.LATE->"late"
 DropCause.QUEUE_OVERFLOW->"queue full";DropCause.KEYFRAME_WAIT->"key frame wait";DropCause.DECODER_STALL->"decoder";DropCause.SUPERSEDED->"replaced";DropCause.STRAY->"stray"
}
