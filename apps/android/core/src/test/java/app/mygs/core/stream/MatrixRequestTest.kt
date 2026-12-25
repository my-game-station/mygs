package app.mygs.core.stream

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class MatrixRequestTest {
 private val request=JSONObject("""{
  "token":"${"3".repeat(32)}","game":"${"4".repeat(64)}","width":2560,"height":1440,"fps":60,
  "duration":120,"codec":"hevc","bitrate_mbps":40,
  "video_transport":"quic","fec":"off","loss_recovery":"wait","late_window":20,
  "frame_cap":"off","pacing":"off"
 }""")
 @Test fun matrixUseIsExactAndDoesNotFallBackToAnotherMode(){
  val parsed=MatrixRequest.parse(request.toString())
  val negotiated=StreamFacts("hevc",2560,1440,60,false,40000)
  assertTrue(parsed.matches(negotiated))
  assertFalse(parsed.matches(negotiated.copy(codec="h264")))
  assertFalse(parsed.matches(negotiated.copy(height=1080)))
  assertEquals(40000,parsed.preferences.bitrateKbps)
  assertEquals(false,parsed.preferences.fec)
  assertEquals(false,parsed.preferences.pacing)
  assertEquals("quic",parsed.preferences.videoTransport)
  assertEquals(20,parsed.preferences.lateWindowMs)
 }
 @Test fun variantsAreOptionalAndChecked(){
  val plain=MatrixRequest.parse(request.toString())
  assertTrue(plain.saved.isEmpty())
  assertNull(plain.preferences.earlyLoss);assertNull(plain.preferences.fecScheme);assertFalse(plain.preferences.hdr)
  val varied=MatrixRequest.parse(JSONObject(request.toString()).put("latency","balanced").put("frame_pacing","off")
   .put("fec_scheme","xor").put("early_loss","off").put("packet_size","auto").put("hdr","on").toString())
  assertEquals(mapOf("latency" to "balanced","frame_pacing" to "off"),varied.saved)
  assertEquals("xor",varied.preferences.fecScheme);assertEquals(false,varied.preferences.earlyLoss)
  assertEquals("auto",varied.preferences.packetSize);assertTrue(varied.preferences.hdr)
  assertFalse(varied.matches(StreamFacts("hevc",2560,1440,60,false,40000)))
  assertTrue(runCatching{MatrixRequest.parse(JSONObject(request.toString()).put("latency","fast").toString())}.isFailure)
 }
 @Test fun older_drivers_can_still_send_capture(){
  val plain=MatrixRequest.parse(request.toString())
  val legacy=JSONObject(request.toString()).put("capture","compositor_gpu")
  assertEquals(plain,MatrixRequest.parse(legacy.toString()))
 }
 @Test fun malformedRequestsCannotStartAStream(){
  for((key,value) in listOf("game" to "other","duration" to 0,"width" to 1011,"codec" to "auto","fec" to true)){
   assertTrue(runCatching{MatrixRequest.parse(JSONObject(request.toString()).put(key,value).toString())}.isFailure)
  }
 }
}
