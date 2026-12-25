package app.mygs.receiver
import org.junit.Assert.*
import org.junit.Test
class VideoInputQueueTest {
 private fun packet(pts:Long, vararg nals:ByteArray):ByteArray {
  val out=java.io.ByteArrayOutputStream();out.write(1);out.write(java.nio.ByteBuffer.allocate(8).putLong(pts).array())
  for(nal in nals){out.write(byteArrayOf(0,0,0,1));out.write(nal)};return out.toByteArray()
 }
 private fun idr(pts:Long)=packet(pts,byteArrayOf(0x67,66,0,30,0x80.toByte()),byteArrayOf(0x68,0xc0.toByte()),byteArrayOf(0x65,0xb8.toByte()))
 private fun p(pts:Long)=packet(pts,byteArrayOf(0x41,0xe0.toByte()))
 @Test fun unavailableDecoderInputRetainsEveryAuAndSourcePtsInOrder(){
  val q=VideoInputQueue();val first=idr(1234);val second=p(5678);q.enqueue(first);q.enqueue(second)
  q.drain{false};assertEquals("Codec TRY_AGAIN_LATER must retain both reference AUs",2,q.queuedCount)
  val submitted=mutableListOf<ByteArray>();q.drain{submitted.add(it.array());true}
  assertEquals(listOf(first,second),submitted);assertEquals(0,q.queuedCount)
 }
 @Test fun overflowClearsReferencesAndGatesUntilCompleteIdr(){
  val q=VideoInputQueue(maxUnits=2);q.enqueue(idr(1));q.enqueue(p(2));q.enqueue(p(3));q.enqueue(p(4))
  assertEquals(0,q.queuedCount);assertEquals(2L,q.dropped);assertEquals(2L,q.gated);assertTrue(q.takeFlush());assertFalse(q.takeFlush())
  q.enqueue(idr(5));q.enqueue(p(6));val pts=mutableListOf<Long>();q.drain{pts.add(it.getLong(1));true}
  assertEquals(listOf(5L,6L),pts);assertEquals(2L,q.recoveries)
 }
 @Test fun discontinuityPreservesAudioClockIndependenceAndRequiresParameters(){
  val q=VideoInputQueue();q.enqueue(idr(1));q.drain{true};q.discontinuity();assertTrue(q.takeFlush())
  q.enqueue(packet(2,byteArrayOf(0x65,0xb8.toByte())));q.enqueue(p(3));assertEquals(0,q.queuedCount)
  q.enqueue(idr(4));assertEquals(1,q.queuedCount);assertEquals(2L,q.gated)
  q.reset();q.enqueue(p(5));assertEquals(0,q.queuedCount);assertFalse(q.takeFlush())
 }
 @Test fun byteBoundAndPartialProgressPreserveRemainingAu(){
  val first=idr(1);val q=VideoInputQueue(maxBytes=first.size+p(2).size);q.enqueue(first);q.enqueue(p(2))
  var available=true;q.drain{if(available){available=false;true}else false};assertEquals(1,q.queuedCount)
  assertEquals(p(2).size,q.queuedBytes);q.drain{true};assertEquals(0,q.queuedBytes)
  q.enqueue(idr(3));q.enqueue(p(4));q.enqueue(p(5));assertEquals(0,q.queuedCount);assertTrue(q.takeFlush())
 }
 private fun ffmpeg(vararg arguments:String):ByteArray {
  val child=ProcessBuilder(listOf("ffmpeg","-v","error")+arguments).redirectError(ProcessBuilder.Redirect.INHERIT).start()
  val output=child.inputStream.readBytes();assertEquals("CPU synthetic ffmpeg command",0,child.waitFor());return output
 }
 private fun hashes(bytes:ByteArray):List<String> {
  val file=java.io.File.createTempFile("mygs-owned-synthetic-", ".h264")
  try{file.writeBytes(bytes);return String(ffmpeg("-f","h264","-i",file.absolutePath,"-f","framemd5","pipe:1")).lines().filter{it.isNotBlank()&&!it.startsWith("#")}.map{it.substringAfterLast(',').trim()}}
  finally{file.delete()}
 }
 @Test fun encodedHighMotionPixelsRemainExactThroughInputStallsAndOverflow(){
  val encoded=ffmpeg("-f","lavfi","-i","testsrc2=size=320x180:rate=60","-frames:v","120","-c:v","libx264","-preset","ultrafast","-tune","zerolatency","-g","30","-bf","0","-x264-params","aud=1:scenecut=0:repeat-headers=1","-f","h264","pipe:1")
  val starts=(0 until encoded.size-4).filter{encoded[it]==0.toByte()&&encoded[it+1]==0.toByte()&&encoded[it+2]==0.toByte()&&encoded[it+3]==1.toByte()&&(encoded[it+4].toInt()and 31)==9}
  assertEquals(120,starts.size);val baseline=hashes(encoded);assertEquals(120,baseline.size)
  val packets=starts.mapIndexed{i,start->byteArrayOf(1)+java.nio.ByteBuffer.allocate(8).putLong(1_000_000L+i*1000).array()+encoded.copyOfRange(start,starts.getOrElse(i+1){encoded.size})}
  val q=VideoInputQueue();val submitted=java.io.ByteArrayOutputStream()
  for(packet in packets){q.enqueue(packet);q.drain{false};assertEquals(1,q.queuedCount);q.drain{submitted.write(it.array(),9,it.limit()-9);true}}
  assertEquals(baseline,hashes(submitted.toByteArray()));assertEquals(120L,q.inputUnavailable);assertEquals(0L,q.discontinuities)
  q.reset();submitted.reset();val ids=mutableListOf<Int>();var flushes=0
  for((id,packet) in packets.withIndex()){
   q.enqueue(packet);if(q.takeFlush())flushes++
   q.drain{if(id in 5..29)false else{ids.add(((it.getLong(1)-1_000_000L)/1000).toInt());submitted.write(it.array(),9,it.limit()-9);true}}
  }
  assertEquals((0..4).toList()+(30..119).toList(),ids);assertEquals(1,flushes)
  assertEquals(ids.map{baseline[it]},hashes(submitted.toByteArray()));assertEquals(24L,q.dropped)
  println("decoded integrity: Kotlin input retries=120 exact frames, overflow=95 exact frames; ${q.metrics()}")
 }
 @Test fun hevcAndAv1RecoveryPointsAreRecognised(){
  // HEVC NAL headers: VPS 32, SPS 33, PPS 34, IDR_W_RADL 19, TRAIL_R 1.
  fun nal(type:Int)=byteArrayOf((type shl 1).toByte(),1,0x80.toByte())
  val irap=packet(1,nal(32),nal(33),nal(34),nal(19))
  assertTrue(VideoInputQueue.recoveryPoint("hevc",irap))
  assertFalse("Parameter sets without VPS",VideoInputQueue.recoveryPoint("hevc",packet(1,nal(33),nal(34),nal(19))))
  assertFalse(VideoInputQueue.recoveryPoint("hevc",packet(1,nal(1))))
  assertFalse("An H264 IDR is not HEVC",VideoInputQueue.recoveryPoint("hevc",idr(1)))
  val q=VideoInputQueue();q.codec="hevc";q.enqueue(packet(1,nal(1)));q.enqueue(irap);assertEquals(1L,q.gated);assertEquals(1,q.queuedCount)
  // AV1 OBUs with size fields: temporal delimiter 2, sequence header 1, frame 6.
  fun obu(type:Int,vararg payload:Byte)=byteArrayOf(((type shl 3) or 2).toByte(),payload.size.toByte())+payload
  fun tu(vararg obus:ByteArray):ByteArray{val out=java.io.ByteArrayOutputStream();out.write(1);out.write(ByteArray(8));obus.forEach{out.write(it)};return out.toByteArray()}
  assertTrue(VideoInputQueue.recoveryPoint("av1",tu(obu(2),obu(1,0,0,1),obu(6,1,2,3))))
  assertFalse(VideoInputQueue.recoveryPoint("av1",tu(obu(2),obu(6,1,2,3))))
  assertFalse("A truncated OBU is not trusted",VideoInputQueue.recoveryPoint("av1",tu(byteArrayOf(0x12,50),obu(1,0))))
 }
 @Test fun everyUnitLeavingTheQueueIsReleasedOnce(){
  val released=mutableListOf<java.nio.ByteBuffer>()
  val q=VideoInputQueue(maxUnits=2,release={released.add(it)})
  val gatedUnit=java.nio.ByteBuffer.wrap(p(1));q.enqueue(gatedUnit);assertSame(gatedUnit,released.single())
  val first=java.nio.ByteBuffer.wrap(idr(2));q.enqueue(first);q.drain{false};assertEquals(1,released.size)
  q.drain{true};assertSame(first,released.last())
  q.enqueue(idr(3));q.enqueue(p(4));q.discontinuity();assertEquals(4,released.size);assertEquals(0,q.queuedBytes)
  q.enqueue(idr(5));q.reset();assertEquals(5,released.size)
 }
}
