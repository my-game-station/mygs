package app.mygs.receiver

import org.junit.Assert.*
import org.junit.Test

class VideoTimingDiagnosticsTest {
 @Test fun measuresCodecSchedulingAndActualPresentationSeparately(){
  val timing=VideoTimingDiagnostics()
  timing.admitted(10,100)
  timing.output(10,130,200,45,1)
  // A scheduled output alone is not a presented frame.
  val scheduled=timing.snapshot()
  assertEquals(1L,scheduled.decoded.count);assertEquals(30L,scheduled.decoded.maxNs)
  assertEquals(70L,scheduled.lead.maxNs);assertEquals(45L,scheduled.audioDelay.maxNs)
  assertEquals(0L,scheduled.presented.count)
  // A window that measured nothing has no mean, rather than a mean of zero.
  assertNull(scheduled.presented.meanUs());assertEquals(0L,scheduled.decoded.meanUs())
  timing.rendered(10,205,1)
  val actual=timing.snapshot()
  assertEquals(105L,actual.presented.maxNs);assertEquals(75L,actual.surface.maxNs)
  assertEquals(5L,actual.scheduleError.maxNs);assertEquals(0,actual.pending)
  assertEquals(0L,timing.snapshot().presented.count)
 }
 @Test fun trackingAndCallbackQueueStayBoundedWhenCallbacksOrDrainsStall(){
  val timing=VideoTimingDiagnostics(2)
  for(pts in 1L..3L){timing.admitted(pts,0);timing.output(pts,10,20,null,1)}
  for(pts in 1L..3L)timing.rendered(pts,30,1)
  val result=timing.snapshot()
  assertEquals(1L,result.evicted);assertEquals(1L,result.callbackOverflow)
  assertEquals(1L,result.unmatched);assertEquals(1L,result.presented.count)
  assertEquals(1,result.pending)
  timing.rendered(3,40,1)
  assertEquals(1L,timing.snapshot().presented.count)
 }
 @Test fun dropsAndDecoderRecreationCannotProduceFalsePresentationSamples(){
  val timing=VideoTimingDiagnostics()
  timing.admitted(1,0);timing.output(1,10,null,null,1)
  assertEquals(0,timing.snapshot().pending)
  timing.admitted(2,20);timing.output(2,30,40,null,1)
  timing.clearPending()
  timing.admitted(2,50);timing.output(2,60,70,null,2)
  timing.rendered(2,45,1);timing.rendered(2,75,2)
  val result=timing.snapshot()
  assertEquals(1L,result.unmatched);assertEquals(25L,result.presented.maxNs)
 }
 @Test fun negativeAudioOffsetsAndEarlyPresentationArePreserved(){
  val timing=VideoTimingDiagnostics()
  timing.admitted(1,0);timing.output(1,10,30,-20,1);timing.rendered(1,25,1)
  val result=timing.snapshot()
  assertEquals(-20L,result.audioDelay.meanNs);assertEquals(-20L,result.audioDelay.maxNs)
  assertEquals(-5L,result.scheduleError.meanNs)
 }
 @Test(timeout=5000) fun concurrentCallbackHandoffAccountsForEveryEventWithoutBlocking(){
  val timing=VideoTimingDiagnostics(8)
  val producer=Thread {for(pts in 1L..10000L)timing.rendered(pts,pts,1)}
  var accounted=0L
  producer.start()
  while(producer.isAlive){val sample=timing.snapshot();accounted+=sample.unmatched+sample.callbackOverflow}
  producer.join()
  val tail=timing.snapshot();accounted+=tail.unmatched+tail.callbackOverflow
  assertEquals(10000L,accounted)
 }
 @Test fun framesReplacedOnTheSurfaceAndTheDecodeBacklogAreCounted(){
  val timing=VideoTimingDiagnostics()
  for(pts in 1L..4L)timing.admitted(pts,pts)
  // 1 and 2 reach the surface, 3 is decoded and shown, 4 is still in the decoder.
  for(pts in 1L..3L)timing.output(pts,10,10,null,1)
  timing.rendered(3,20,1)
  val result=timing.snapshot()
  assertEquals(2L,result.superseded);assertEquals(1L,result.presented.count)
  assertEquals(1,result.pending);assertEquals(1,result.decoding);assertEquals(4,result.maxDecoding)
  val next=timing.snapshot()
  assertEquals(0L,next.superseded);assertEquals(0,next.maxDecoding)
 }
}
