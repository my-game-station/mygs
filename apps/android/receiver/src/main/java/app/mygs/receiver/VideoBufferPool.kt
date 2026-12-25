package app.mygs.receiver

import java.nio.ByteBuffer

/** Direct buffers the transport fills with encoded access units, reused once the decoder has
 * them, so a stream's steady state allocates nothing per frame. At most [keep] are out at once:
 * a backlog past that gets none, so its units arrive as arrays of their own size. Receiver-worker confined. */
internal class VideoBufferPool(initialBytes:Int=512*1024,private val maxBytes:Int=8*1024*1024,private val keep:Int=4) {
 private val free=java.util.ArrayDeque<ByteBuffer>()
 /** Capacity of buffers handed out now; grows to fit the largest unit seen. */
 var bufferBytes=initialBytes;private set
 /** Buffers created so far: flat once the stream is in steady state. */
 var allocated=0L;private set
 private var out=0
 private var offered:ByteBuffer?=null
 /** Keeps the same offer across transport polls that do not fill a buffer. */
 fun offer():ByteBuffer?=offered?:acquire().also{offered=it}
 /** The transport filled this offer and passed it on to the decoder queue. */
 fun filled(unit:ByteBuffer){if(unit===offered)offered=null}
 /** A cleared buffer, or null while [keep] are with the transport, the queue or the decoder. */
 fun acquire():ByteBuffer?{
  if(out>=keep)return null
  out++
  return (free.pollLast()?:ByteBuffer.allocateDirect(bufferBytes).also{allocated++}).apply{clear()}
 }
 /** Takes back a unit the decoder consumed or the queue dropped; heap and outgrown buffers are left to the GC. */
 fun release(unit:ByteBuffer){
  if(!unit.isDirect)return
  out=maxOf(0,out-1)
  if(unit.capacity()>=bufferBytes&&free.size<keep)free.addLast(unit)
 }
 /** A unit arrived too big for the pooled buffers: later buffers fit it. */
 fun grow(bytes:Int){
  if(bytes<=bufferBytes||bufferBytes>=maxBytes)return
  bufferBytes=minOf(maxBytes,Integer.highestOneBit(bytes-1) shl 1);free.clear()
  // The oversized frame arrived as an array; retire the offer the transport could not fill.
  offered?.let(::release);offered=null
 }
}
