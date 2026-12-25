package app.mygs.core.stream

import app.mygs.receiver.DropCause
import app.mygs.receiver.ReceiverTelemetry
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class StreamSummaryTest {
 private fun video(rendered:Long=3600,dropped:Long=0,decodeUs:Long?=null,freezes:Long=0)=
  ReceiverTelemetry(rendered,dropped,null,0,0,0,0,0,null,decodeUs=decodeUs,freezes=freezes)

 @Test fun aSessionWithNoFrameHasNoSummary(){assertNull(streamSummary(video(rendered=0),null,emptyMap()))}

 @Test fun listsTotalsCausesAndLatencyParts(){
  val net=JSONObject("""{"dropped_frames":10,"late_frames":4,"total_loss_percent":0.4,"repaired_frames":12,"capture_ms":2.5,"host_ms":4.5,"rtt_ms":12.0}""")
  val drops=mapOf(DropCause.PACKET_LOSS to 9L,DropCause.DECODER_STALL to 2L,DropCause.LATE to 0L)
  assertEquals("Freezes 2 · dropped 12 (loss 9, decoder 2) · late 4 · loss 0.40% · FEC repairs 12 · decode 3.2 ms · capture 2.5 ms · encode 4.5 ms · RTT 12.0 ms",
   streamSummary(video(dropped=2,decodeUs=3200,freezes=2),net,drops))
 }

 @Test fun aBlockedUdpPortIsNamedInTheSummary(){
  assertEquals("Freezes 0 · dropped 0 · $UDP_BLOCKED_TEXT",streamSummary(video(),JSONObject("""{"udp_blocked":true}"""),emptyMap()))
 }

 @Test fun aCleanStreamSaysSoBriefly(){
  assertEquals("Freezes 0 · dropped 0",streamSummary(video(),JSONObject("""{"dropped_frames":0,"total_loss_percent":0.0}"""),emptyMap()))
 }
}
