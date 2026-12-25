package app.mygs.receiver
import org.junit.Assert.*
import org.junit.Test
class DiagnosticWindowTest {
 @Test fun summariesAreBoundedAndResetTheirMaximum(){
  val window=DiagnosticWindow(100)
  assertNull(window.sample(0,5));assertNull(window.sample(99,70))
  assertEquals(DiagnosticWindow.Summary(3,70),window.sample(100,20))
  assertNull(window.sample(199,1))
  assertEquals(DiagnosticWindow.Summary(2,3),window.sample(200,3))
 }
 @Test fun longStallProducesOneSummaryWithoutCatchupBurst(){
  val window=DiagnosticWindow(100)
  assertNull(window.sample(0))
  assertEquals(DiagnosticWindow.Summary(2,1000),window.sample(1000,1000))
  assertNull(window.sample(1001))
 }
 @Test fun pcmAgeObservationPreservesExpiredTailUntilNormalDrain(){
  val queue=PcmQueue();val bytes=ByteArray(16){it.toByte()}
  assertNull(queue.oldestAgeMs(0));queue.enqueue(bytes,100)
  assertEquals(0L,queue.oldestAgeMs(99));assertEquals(100L,queue.oldestAgeMs(200))
  assertEquals(16,queue.queuedBytes);assertEquals(0L,queue.droppedBytes)
  val actual=mutableListOf<Byte>();queue.drain(101){data,offset,size->actual.addAll(data.slice(offset until offset+size));size}
  assertEquals(bytes.toList(),actual);assertNull(queue.oldestAgeMs(201))
 }
}
