package app.mygs.receiver

import java.nio.ByteBuffer

/** Bounded encoded AU retry queue. A lost reference invalidates all dependent
 * inputs; every IDR from the native gate carries its validated SPS/PPS. A unit is the
 * packet from position 0 to its limit; [release] gets every unit the queue lets go of. */
internal class VideoInputQueue(private val maxBytes:Int=8*1024*1024,private val maxUnits:Int=24,private val release:(ByteBuffer)->Unit={}) {
 private val pending=java.util.ArrayDeque<ByteBuffer>()
 private var ready=false
 private var flushPending=false
 var codec="h264"
 var queuedBytes=0;private set
 val queuedCount:Int get()=pending.size
 var inputUnavailable=0L;private set
 var dropped=0L;private set
 var gated=0L;private set
 var discontinuities=0L;private set
 var recoveries=0L;private set
 var submitted=0L;private set
 private fun clearPending(){while(pending.isNotEmpty())release(pending.removeFirst());queuedBytes=0}
 fun reset(){clearPending();ready=false;flushPending=false}
 fun discontinuity(){discontinuities++;dropped+=pending.size;clearPending();ready=false;flushPending=true}
 fun takeFlush():Boolean {val value=flushPending;flushPending=false;return value}
 fun enqueue(packet:ByteArray)=enqueue(ByteBuffer.wrap(packet))
 fun enqueue(unit:ByteBuffer){
  val size=unit.limit()
  if(size<10||size>maxBytes){discontinuity();dropped++;release(unit);return}
  if(pending.size>=maxUnits||queuedBytes+size>maxBytes)discontinuity()
  if(!ready){if(!recoveryPoint(codec,unit)){gated++;release(unit);return};ready=true;recoveries++}
  pending.addLast(unit);queuedBytes+=size
 }
 /** submit gets each unit at position 0; the unit is released once submit returns true. */
 fun drain(submit:(ByteBuffer)->Boolean){
  while(pending.isNotEmpty()){
   val unit=pending.first
   unit.position(0)
   if(!submit(unit)){inputUnavailable++;return}
   pending.removeFirst();queuedBytes-=unit.limit();submitted++;release(unit)
  }
 }
 companion object {
  /** Whether decoding can start at this unit: an H264 IDR or HEVC IRAP with its parameter
   * sets and no dependent slices, or an AV1 temporal unit carrying a sequence header. */
  internal fun recoveryPoint(codec:String,packet:ByteArray)=recoveryPoint(codec,ByteBuffer.wrap(packet))
  internal fun recoveryPoint(codec:String,packet:ByteBuffer):Boolean {
   if(codec=="av1")return av1SequenceHeader(packet)
   val hevc=codec=="hevc"
   var vps=!hevc;var sps=false;var pps=false;var idr=false;var dependent=false;var i=9
   while(i+3<packet.limit()){
    val prefix=if(packet.get(i)==0.toByte()&&packet.get(i+1)==0.toByte()){
     if(packet.get(i+2)==1.toByte())3 else if(i+4<packet.limit()&&packet.get(i+2)==0.toByte()&&packet.get(i+3)==1.toByte())4 else 0
    }else 0
    if(prefix==0){i++;continue}
    val header=packet.get(i+prefix).toInt()
    if(hevc)when((header shr 1)and 63){32->vps=true;33->sps=true;34->pps=true;in 16..21->idr=true;in 0..9->dependent=true}
    else when(header and 31){7->sps=true;8->pps=true;5->idr=true;in 1..4->dependent=true}
    i+=prefix+1
   }
   return vps&&sps&&pps&&idr&&!dependent
  }
  // shortcut: a sequence header marks a key frame because MyGS encoders repeat it on each one; parse the frame header if an encoder stops doing so.
  private fun av1SequenceHeader(packet:ByteBuffer):Boolean {
   var i=9
   while(i<packet.limit()){
    val header=packet.get(i).toInt()
    if((header shr 3)and 15==1)return true
    if((header shr 1)and 1==0)return false
    i+=1+((header shr 2)and 1)
    var size=0L;var shift=0
    while(true){if(i>=packet.limit()||shift>56)return false;val b=packet.get(i++).toInt();size=size or((b and 127).toLong() shl shift);shift+=7;if(b and 128==0)break}
    if(size>packet.limit()-i)return false
    i+=size.toInt()
   }
   return false
  }
 }
 fun metrics()="submitted=$submitted pending=$queuedCount bytes=$queuedBytes inputUnavailable=$inputUnavailable dropped=$dropped gated=$gated discontinuities=$discontinuities recoveries=$recoveries"
}
