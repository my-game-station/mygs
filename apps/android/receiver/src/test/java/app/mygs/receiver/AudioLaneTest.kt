package app.mygs.receiver

import java.util.Collections
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import org.junit.Assert.*
import org.junit.Test

class AudioLaneTest {
 private class Recorder(val onPacket:(ByteArray)->Unit={},val backlog:()->Boolean={false}):AudioLane.Sink {
  val events:MutableList<String> =Collections.synchronizedList(mutableListOf())
  val threads:MutableSet<String> =Collections.synchronizedSet(mutableSetOf())
  @Volatile var pumps=0
  val stopped=CountDownLatch(1)
  override fun packet(data:ByteArray,offset:Int,ptsNs:Long?,arrivalNs:Long){
   threads+=Thread.currentThread().name
   events+="packet ${data.slice(offset until data.size).joinToString(",")} pts=$ptsNs at=$arrivalNs";onPacket(data)
  }
  override fun event(packet:ByteArray,arrivalNs:Long){threads+=Thread.currentThread().name;events+="event ${packet.joinToString(",")}"}
  override fun pump(handoffDrops:Long):Boolean{threads+=Thread.currentThread().name;pumps++;return backlog()}
  override fun stopped(){events+="stopped";stopped.countDown()}
 }
 private fun waitFor(condition:()->Boolean){
  val until=System.nanoTime()+2_000_000_000L
  while(!condition()){check(System.nanoTime()<until){"timed out"};Thread.sleep(1)}
 }

 @Test fun packetsAndControlCallsRunInOrderOnTheAudioThread(){
  val sink=Recorder();val lane=AudioLane(sink)
  lane.offer(byteArrayOf(9,1,2),1,10L,100L,borrowed=false)
  lane.post{sink.events+="mute"}
  lane.offer(byteArrayOf(3,4),0,null,200L,borrowed=false)
  lane.close()
  assertEquals(listOf("packet 1,2 pts=10 at=100","mute","packet 3,4 pts=null at=200","stopped"),sink.events)
  assertEquals(setOf("mss-audio"),sink.threads)
 }
 @Test fun aHangClosesTheLaneFromTheWatcherAndTheWorkersLaterCloseReturnsAtOnce(){
  val sink=Recorder();val lane=AudioLane(sink)
  val watcher=Thread{lane.close()}.apply{start();join(2000)}
  assertFalse(watcher.isAlive);assertEquals(listOf("stopped"),sink.events)
  val at=System.nanoTime();lane.close()
  assertTrue(System.nanoTime()-at<500_000_000L);assertEquals(listOf("stopped"),sink.events)
 }
 @Test fun aBorrowedArrayIsCopiedOnceSoTheWorkerMayReuseIt(){
  val sink=Recorder();val lane=AudioLane(sink)
  val scratch=ByteArray(13){it.toByte()}
  lane.offer(scratch,9,5L,1L,borrowed=true)
  scratch.fill(0)
  lane.close()
  assertEquals("packet 9,10,11,12 pts=5 at=1",sink.events.first())
 }
 @Test fun aStuckAudioThreadDropsPacketsButNeverControlCallsAndNeverBlocksTheWorker(){
  val entered=CountDownLatch(1);val release=CountDownLatch(1)
  val sink=Recorder(onPacket={entered.countDown();release.await()})
  val lane=AudioLane(sink,maxPackets=2)
  lane.offer(byteArrayOf(1),0,null,0,false)
  assertTrue(entered.await(2,TimeUnit.SECONDS))
  // The first packet is being written; two more fit, the next two are refused at once.
  repeat(4){lane.offer(byteArrayOf(2),0,null,0,false)}
  lane.post{sink.events+="configure"}
  assertEquals(2L,lane.dropped)
  release.countDown()
  lane.close()
  assertEquals(listOf("packet 1 pts=null at=0","packet 2 pts=null at=0","packet 2 pts=null at=0","configure","stopped"),sink.events)
 }
 @Test fun aFailureOnTheAudioThreadIsRethrownOnTheWorkerAndTheOutputIsReleased(){
  val sink=Recorder(onPacket={error("Audio output write failed (-6)")})
  val lane=AudioLane(sink)
  lane.check()
  lane.offer(byteArrayOf(1),0,null,0,false)
  assertTrue(sink.stopped.await(2,TimeUnit.SECONDS))
  try{lane.check();fail()}catch(e:IllegalStateException){assertEquals("Audio output write failed (-6)",e.message)}
  lane.close()
 }
 @Test fun withASourceTheThreadTakesAudioItselfAndStillRunsControlCalls(){
  val sink=Recorder();val lane=AudioLane(sink)
  val transport=java.util.concurrent.LinkedBlockingQueue<ByteArray>();val waits=Collections.synchronizedList(mutableListOf<Long>())
  lane.source={wait->waits+=wait;transport.poll(wait,TimeUnit.MILLISECONDS)}
  transport.put(byteArrayOf(2,1,2));transport.put(byteArrayOf(3,4))
  waitFor{sink.events.size==2}
  lane.post{sink.events+="mute"}
  waitFor{"mute" in sink.events}
  lane.close()
  assertEquals(listOf("event 2,1,2","event 3,4","mute","stopped"),sink.events)
  assertEquals(setOf("mss-audio"),sink.threads)
  // Idle, the thread waits in the source rather than in its own queue.
  assertTrue(waits.isNotEmpty()&&waits.all{it==20L})
 }
 @Test fun pcmTheOutputDidNotTakeIsRetriedWithoutWaitingForTheNextPacket(){
  val sink=Recorder(backlog={true})
  val lane=AudioLane(sink)
  lane.offer(byteArrayOf(1),0,null,0,false)
  // Retried every millisecond: 20 pumps take about 20 ms, where the 20 ms idle wake would need 400.
  val start=System.nanoTime()
  waitFor{sink.pumps>=20}
  assertTrue(System.nanoTime()-start<300_000_000L)
  lane.close()
  assertEquals(1,sink.events.count{it.startsWith("packet")})
 }
}
