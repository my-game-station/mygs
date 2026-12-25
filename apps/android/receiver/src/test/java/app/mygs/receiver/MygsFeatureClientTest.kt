package app.mygs.receiver

import org.junit.Assert.*
import org.junit.Test
import java.util.concurrent.*
import java.util.concurrent.atomic.AtomicInteger

class MygsFeatureClientTest {
 private class Wire:FeatureTransport {
  val calls=AtomicInteger();val running=AtomicInteger();val peak=AtomicInteger();val states=ConcurrentHashMap<Long,CountDownLatch>();val next=java.util.concurrent.atomic.AtomicLong()
  val pools=ConcurrentHashMap<Long,Long>();val released=ConcurrentHashMap.newKeySet<Long>()
  override fun open(pool:Long):Long=next.incrementAndGet().also{states[it]=CountDownLatch(1);pools[it]=pool}
  override fun call(id:Long,address:String,certificate:ByteArray,request:String):ByteArray {
   calls.incrementAndGet();val count=running.incrementAndGet();peak.accumulateAndGet(count,::maxOf)
   try{assertTrue(states[id]!!.await(3,TimeUnit.SECONDS));throw CancellationException("Native IO cancelled")}finally{running.decrementAndGet()}
  }
  override fun close(id:Long){states[id]?.countDown()}
  override fun release(pool:Long):Int{assertTrue("cancel calls before closing their connection",pools.filterValues{it==pool}.keys.all{states[it]!!.count==0L});released.add(pool);return 1}
 }
 private val request="{\"request_id\":7,\"method\":\"GET\",\"path\":\"/mygs/v1/library\"}"
 @Test fun closeCancelsPendingNativeIoAndSharedHostLimitAcrossClients() {
  val wire=Wire();val a=MygsFeatureClient("127.0.0.1:48200",byteArrayOf(1),wire){false};val b=MygsFeatureClient("127.0.0.1:48200",byteArrayOf(1),wire){false}
  val pool=Executors.newFixedThreadPool(8)
  val tasks=(0..7).map{index->pool.submit{runCatching{(if(index%2==0)a else b).feature(request)}}}
  val deadline=System.nanoTime()+TimeUnit.SECONDS.toNanos(3);while(wire.calls.get()<4&&System.nanoTime()<deadline)Thread.sleep(2)
  assertEquals(4,wire.calls.get());Thread.sleep(30);assertEquals(4,wire.peak.get())
  a.close();b.close();tasks.forEach{it.get(2,TimeUnit.SECONDS)};assertEquals(0,wire.running.get());pool.shutdownNow()
  assertThrows(IllegalStateException::class.java){a.feature(request)}
 }
 @Test fun callsOfOneClientShareAPoolThatCloseReleasesOnce() {
  val wire=Wire();val a=MygsFeatureClient("127.0.0.1:48202",byteArrayOf(1),wire){false};val b=MygsFeatureClient("127.0.0.1:48202",byteArrayOf(1),wire){false}
  val pool=Executors.newFixedThreadPool(4)
  val tasks=(0..3).map{index->pool.submit{runCatching{(if(index<2)a else b).feature(request)}}}
  val deadline=System.nanoTime()+TimeUnit.SECONDS.toNanos(3);while(wire.calls.get()<4&&System.nanoTime()<deadline)Thread.sleep(2)
  val byClient=wire.pools.values.groupingBy{it}.eachCount()
  assertEquals("Two calls per client, each client its own pool",listOf(2,2),byClient.values.toList())
  a.close();assertEquals(1,wire.released.size);a.close();assertEquals(1,wire.released.size)
  b.close();assertEquals(byClient.keys,wire.released.toSet())
  tasks.forEach{it.get(2,TimeUnit.SECONDS)};pool.shutdownNow()
 }
 @Test fun uiThreadIsRejectedBeforeAnyIo() {
  val wire=Wire();val a=MygsFeatureClient("127.0.0.1:48200",byteArrayOf(1),wire){true}
  assertThrows(IllegalStateException::class.java){a.feature(request)};assertEquals(0,wire.calls.get());a.close()
 }
 @Test fun closingWaitingClientDoesNotNeedAnotherClientsOccupiedPermits() {
  val wire=Wire();val owner=MygsFeatureClient("127.0.0.1:48201",byteArrayOf(1),wire){false}
  val waiting=MygsFeatureClient("127.0.0.1:48201",byteArrayOf(1),wire){false}
  val pool=Executors.newFixedThreadPool(5)
  val owners=(1..4).map{pool.submit{runCatching{owner.feature(request)}}}
  val deadline=System.nanoTime()+TimeUnit.SECONDS.toNanos(3);while(wire.running.get()<4&&System.nanoTime()<deadline)Thread.sleep(2)
  assertEquals(4,wire.running.get());val blocked=pool.submit{runCatching{waiting.feature(request)}}
  Thread.sleep(50);waiting.close();blocked.get(500,TimeUnit.MILLISECONDS)
  assertEquals("Other client still owns all four sockets",4,wire.running.get());assertEquals(4,wire.calls.get())
  owner.close();owners.forEach{it.get(2,TimeUnit.SECONDS)};pool.shutdownNow()
 }

}
