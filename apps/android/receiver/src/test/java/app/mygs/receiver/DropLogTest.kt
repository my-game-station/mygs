package app.mygs.receiver

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class DropLogTest {
 @Test fun lineNamesTimeCauseAndTheRightIdKind(){
  assertEquals("drop atMs=12.034 cause=late frame=7",DropEvent(12_034_567,DropCause.LATE,7).line())
  assertEquals("drop atMs=3.000 cause=superseded ptsUs=99",DropEvent(3_000_000,DropCause.SUPERSEDED,99).line())
 }
 @Test fun nativeAndDecoderDropsMergeInTimeOrderAndLeaveTheMetrics(){
  val log=DropLog()
  log.record(DropEvent(5_000_000,DropCause.DECODER_STALL,40))
  val metrics=JSONObject("""{"video_gated":1,"drops":{"overwritten":2,"events":[{"id":3,"cause":"packet_loss","age_us":4000},{"id":9,"cause":"unknown","age_us":0}]}}""")
  log.recordNative(metrics,10_000_000)
  assertFalse(metrics.has("drops"));assertEquals(1,metrics.getInt("video_gated"))
  assertEquals(listOf("drop atMs=5.000 cause=decoder_stall ptsUs=40","drop atMs=6.000 cause=packet_loss frame=3"),log.takeLines())
  assertTrue(log.takeLines().isEmpty())
  assertEquals(2L,log.overwritten);assertEquals(1L,log.totals()[DropCause.PACKET_LOSS])
  assertEquals(listOf(3L),log.recent(5_500_000).map{it.id})
 }
 @Test fun historyAndUnloggedLinesStayBounded(){
  val log=DropLog(2)
  for(id in 1L..3L)log.record(DropEvent(id,DropCause.WINDOW_FULL,id))
  assertEquals(listOf(2L,3L),log.recent().map{it.id});assertEquals(1L,log.overwritten)
  assertEquals(3L,log.totals()[DropCause.WINDOW_FULL])
  assertEquals("drop unlogged=1",log.takeLines().last())
 }
 @Test fun decoderAndPresentationDropsNameTheirCause(){
  val timing=VideoTimingDiagnostics()
  timing.admitted(1,0);timing.output(1,10,null,null,1)
  timing.admitted(2,0);timing.output(2,10,20,null,1)
  timing.admitted(3,0)
  timing.admitted(4,0);timing.output(4,10,20,null,1)
  timing.rendered(4,30,1)
  assertEquals(listOf(DropEvent(10,DropCause.DECODER_STALL,1),DropEvent(30,DropCause.SUPERSEDED,2),DropEvent(30,DropCause.DECODER_STALL,3)),timing.snapshot().drops)
  assertTrue(timing.snapshot().drops.isEmpty())
 }
}
