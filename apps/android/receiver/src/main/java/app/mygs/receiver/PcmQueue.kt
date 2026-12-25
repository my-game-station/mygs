package app.mygs.receiver

/**
 * Bounded decoded PCM; partial/nonblocking writes retain their exact tails. [frameBytes] is one S16 frame of
 * the layout (4 stereo, 12 for 5.1, 16 for 7.1), or 1 for a Dolby bitstream, whose timestamps are not advanced.
 */
class PcmQueue(private val maxBytes:Int=19200,private val maxAgeMs:Long=50,private val frameBytes:Int=4) {
 init{require(frameBytes==1||frameBytes in listOf(4,12,16))}
 /** Frames in [bytes]; a bitstream has none to count. */
 private fun frames(bytes:Int):Long=if(frameBytes==1)0 else (bytes/frameBytes).toLong()
 private inner class Chunk(
  val data:ByteArray,val start:Int,val received:Long,val ptsNs:Long?,val dueNs:Long?
 ){
  var consumed=0
  val remaining:Int get()=data.size-start-consumed
  fun currentPts():Long?=ptsNs?.let{Math.addExact(it,MediaTimes.framesToNs(frames(consumed)))}
 }
 private val queue=java.util.ArrayDeque<Chunk>()
 var queuedBytes=0;private set
 var droppedBytes=0L;private set
 var writeErrors=0L;private set

 fun enqueue(data:ByteArray,now:Long,ptsNs:Long?=null,dueNs:Long?=null,start:Int=0){
  require(start in data.indices)
  val size=data.size-start
  require(size%frameBytes==0)
  require(ptsNs==null||(ptsNs>=0&&ptsNs<=Long.MAX_VALUE-MediaTimes.framesToNs(frames(size))))
  expire(now)
  if(size>maxBytes){droppedBytes+=size;return}
  while(queuedBytes+size>maxBytes)drop()
  queue.addLast(Chunk(data,start,now,ptsNs,dueNs))
  queuedBytes+=size
 }

 private fun drop(){
  val bytes=queue.removeFirst().remaining
  queuedBytes-=bytes;droppedBytes+=bytes
 }
 private fun expire(now:Long){
  while(queue.isNotEmpty()){
   val chunk=queue.first
   val due=chunk.dueNs?.div(1_000_000L)?:chunk.received
   if(now-maxOf(chunk.received,due)<=maxAgeMs)return
   drop()
  }
 }
 fun drain(now:Long,write:(ByteArray,Int,Int)->Int)=drainTimed(now){bytes,offset,size,_->write(bytes,offset,size)}
 fun drainTimed(now:Long,write:(ByteArray,Int,Int,Long?)->Int){
  expire(now)
  repeat(8){
   val chunk=queue.peekFirst()?:return
   val remaining=chunk.remaining
   val count=write(chunk.data,chunk.start+chunk.consumed,remaining,chunk.currentPts())
   if(count<0||count>remaining){writeErrors++;error("Audio output write failed ($count)")}
   if(count==0)return
   chunk.consumed+=count;queuedBytes-=count
   if(chunk.remaining==0)queue.removeFirst()
  }
 }

 fun discardBeforePts(originNs:Long){
  while(queue.isNotEmpty()){
   val chunk=queue.first
   val current=chunk.currentPts()?:error("Common PCM timestamp missing")
   if(current>=originNs)return
   val delta=originNs-current
   // A bitstream chunk is one sync frame: it goes whole or stays.
   val available=if(frameBytes==1)1L else chunk.remaining/frameBytes.toLong()
   val frames=if(delta>=MediaTimes.framesToNs(frames(chunk.remaining)))available else(delta*48000L+999_999_999L)/1_000_000_000L
   val trim=if(frameBytes==1)(if(frames>=1)chunk.remaining else 0) else minOf(available,frames).toInt()*frameBytes
   chunk.consumed+=trim;queuedBytes-=trim;droppedBytes+=trim
   if(chunk.remaining==0)queue.removeFirst()else return
  }
 }
 fun firstPtsNs():Long?=queue.peekFirst()?.currentPts()
 /** Observation only: does not expire or mutate queued PCM. */
 fun oldestAgeMs(now:Long):Long?=queue.peekFirst()?.let{(now-it.received).coerceAtLeast(0)}
 fun clear(){queue.clear();queuedBytes=0}
}
