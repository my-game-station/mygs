package app.mygs.receiver
import org.junit.Assert.*
import org.junit.Test
class VideoBufferPoolTest {
 private fun unit(pool:VideoBufferPool,pts:Long,payload:Int):java.nio.ByteBuffer {
  val buffer=pool.acquire()!!;buffer.put(1).putLong(pts)
  // H264 SPS, PPS and IDR so the queue admits it, then filler to the wanted size.
  buffer.put(byteArrayOf(0,0,0,1,0x67,66,0,30,0x80.toByte(),0,0,0,1,0x68,0xc0.toByte(),0,0,0,1,0x65,0xb8.toByte()))
  while(buffer.position()<9+payload)buffer.put(0x11)
  buffer.flip();return buffer
 }
 @Test fun steadyStateReusesBuffersWithoutNewAllocations(){
  val pool=VideoBufferPool(initialBytes=4096)
  val queue=VideoInputQueue(release=pool::release)
  // A decoder that is briefly out of input buffers holds one unit back.
  fun frame(i:Int){queue.enqueue(unit(pool,i.toLong(),500+i%3000));queue.drain{i%4!=0}}
  repeat(8,::frame)
  val warm=pool.allocated
  for(i in 8 until 1008)frame(i)
  queue.drain{true}
  assertEquals("No buffer allocated per frame in steady state",warm,pool.allocated)
  assertTrue(pool.allocated<=2)
 }
 @Test fun anOversizedUnitGrowsLaterBuffersAndRetiresSmallOnes(){
  val pool=VideoBufferPool(initialBytes=1024,maxBytes=8192)
  val small=pool.acquire()!!;pool.grow(3000);assertEquals(4096,pool.bufferBytes)
  pool.release(small);val next=pool.acquire()!!;assertNotSame(small,next);assertEquals(4096,next.capacity())
  pool.grow(1_000_000);assertEquals(8192,pool.bufferBytes)
  pool.release(java.nio.ByteBuffer.wrap(ByteArray(8192)));assertTrue("Heap arrays are not pooled",pool.acquire()!!.isDirect)
 }
 @Test fun consecutiveLargeFramesNeedOnlyOneArrayFallback(){
  val pool=VideoBufferPool(initialBytes=1024,maxBytes=8192,keep=1)
  val frameBytes=3000
  var arrayFallbacks=0
  repeat(100){
   val buffer=pool.offer()!!
   if(buffer.capacity()<frameBytes){
    arrayFallbacks++
    pool.grow(frameBytes)
   }else{
    pool.filled(buffer)
    pool.release(buffer)
   }
  }
  assertEquals(1,arrayFallbacks)
  assertEquals(2L,pool.allocated)
 }
 @Test fun releasedBuffersComeBackClearedAndOnlyKeepAreRetained(){
  val pool=VideoBufferPool(initialBytes=64,keep=2)
  val first=pool.acquire()!!;val second=pool.acquire()!!;first.put(5).flip()
  pool.release(first);pool.release(second)
  assertSame(second,pool.acquire())
  val again=pool.acquire()!!;assertSame(first,again);assertEquals(0,again.position());assertEquals(64,again.limit())
  assertNull("Only keep buffers are ever out",pool.acquire());assertEquals(2L,pool.allocated)
 }
 @Test fun aBacklogPastKeepGetsNoBufferSoPooledMemoryStaysBounded(){
  val pool=VideoBufferPool(initialBytes=64,keep=2)
  val queue=VideoInputQueue(release=pool::release)
  // The decoder takes nothing: two units hold the pooled buffers and the rest must come as arrays.
  queue.enqueue(unit(pool,1,30));queue.enqueue(unit(pool,2,30))
  assertNull(pool.acquire());assertNull(pool.acquire())
  queue.enqueue(java.nio.ByteBuffer.wrap(ByteArray(40)))
  assertNull("A heap unit frees no pooled buffer",pool.acquire())
  queue.drain{true}
  assertNotNull(pool.acquire());assertEquals(2L,pool.allocated)
 }
}
