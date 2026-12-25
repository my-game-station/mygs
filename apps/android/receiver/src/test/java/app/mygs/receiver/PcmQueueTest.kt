package app.mygs.receiver
import org.junit.Assert.*
import org.junit.Test
class PcmQueueTest {
 @Test fun partialAndZeroWritesPreserveEveryByteInOrder(){val q=PcmQueue();val data=ByteArray(16){it.toByte()};q.enqueue(data,100);val sent=mutableListOf<Byte>();var calls=0;q.drain(100){bytes,offset,size->calls++;val n=if(calls==1)4 else 0;for(i in offset until offset+n)sent.add(bytes[i]);n};assertEquals(12,q.queuedBytes);q.drain(101){bytes,offset,size->for(i in offset until offset+size)sent.add(bytes[i]);size};assertEquals(data.toList(),sent);assertEquals(0,q.queuedBytes);assertEquals(0L,q.droppedBytes)}
 @Test fun stalledOutputHasExplicitBoundedLatencyAndDrops(){val q=PcmQueue(16,50);q.enqueue(ByteArray(12),0);q.enqueue(ByteArray(12),1);assertEquals(12,q.queuedBytes);assertEquals(12L,q.droppedBytes);q.drain(100){_,_,_->fail("expired audio must not play");0};assertEquals(0,q.queuedBytes);assertEquals(24L,q.droppedBytes)}
 @Test fun outputErrorsSurfaceRatherThanSilentlyLosingPcm(){val q=PcmQueue();q.enqueue(ByteArray(16),0);try{q.drain(0){_,_,_->-6};fail()}catch(_:IllegalStateException){};assertEquals(1L,q.writeErrors);q.clear();assertEquals(0,q.queuedBytes)}
 @Test fun timedPartialWritesAdvanceSamplePtsAndFutureQueueDoesNotExpireEarly(){val q=PcmQueue();q.enqueue(ByteArray(16),0,10_000_000L,200_000_000L);var writes=0;val pts=mutableListOf<Long?>();q.drainTimed(100){_,_,_,time->pts.add(time);writes++;if(writes==1)4 else 0};assertEquals(12,q.queuedBytes);q.drainTimed(101){_,_,size,time->assertEquals(10_020_833L,time);size};assertEquals(0,q.queuedBytes);q.enqueue(ByteArray(16),0,0,200_000_000);q.drainTimed(260){_,_,_,_->fail("expired scheduled audio must drop");0};assertEquals(16L,q.droppedBytes)}
 @Test fun commonOriginTrimsAudioPrerollAtStereoSampleBoundary(){val q=PcmQueue();q.enqueue(ByteArray(960){(it%251).toByte()},0,0,20_000_000);q.discardBeforePts(2_500_000);assertEquals(480,q.queuedBytes);assertEquals(2_500_000L,q.firstPtsNs());q.discardBeforePts(10_000_000);assertEquals(0,q.queuedBytes)}
 @Test fun surroundLayoutsCountFramesOfTheirOwnSize(){
  // Channels, bytes per frame: 5.1 is 12, 7.1 is 16; 240 frames are one 5 ms packet.
  for((channels,frame) in listOf(2 to 4,6 to 12,8 to 16)){
   assertEquals(frame,AudioStream(channels).frameBytes)
   assertEquals(3840*frame,AudioStream(channels).queueBytes(3840))
   val q=PcmQueue(maxBytes=3840*frame,frameBytes=frame)
   q.enqueue(ByteArray(240*frame),0,10_000_000L,200_000_000L)
   val pts=mutableListOf<Long?>();var first=true
   // 48 frames written, then the rest: the timestamp moves by 1 ms whatever the layout.
   q.drainTimed(0){_,_,size,at->pts+=at;if(first){first=false;48*frame}else size}
   assertEquals(listOf<Long?>(10_000_000L,11_000_000L),pts);assertEquals(0,q.queuedBytes)
   // The preroll trim cuts whole frames: 2.5 ms is 120 of them.
   q.enqueue(ByteArray(240*frame),0,0,20_000_000);q.discardBeforePts(2_500_000)
   assertEquals(120*frame,q.queuedBytes);assertEquals(2_500_000L,q.firstPtsNs())
   // A packet that is not whole frames is refused.
   if(frame>4)assertThrows(IllegalArgumentException::class.java){q.enqueue(ByteArray(frame+4),0)}
  }
  assertThrows(IllegalArgumentException::class.java){PcmQueue(frameBytes=6)}
 }
 @Test fun aDolbyBitstreamIsAByteStreamWithItsFrameTimeKept(){
  val sound=AudioStream(6,"ac3")
  assertTrue(sound.bitstream);assertEquals(1,sound.frameBytes);assertEquals(AudioStream.BITSTREAM_QUEUE,sound.queueBytes(3840))
  val q=PcmQueue(maxBytes=sound.queueBytes(3840),maxAgeMs=100,frameBytes=sound.frameBytes)
  val frame=ByteArray(1792){it.toByte()}
  q.enqueue(frame,0,64_000_000L)
  val sent=mutableListOf<Byte>();val pts=mutableListOf<Long?>();var first=true
  // A partial write keeps the tail; the sync frame keeps one timestamp.
  q.drainTimed(0){data,offset,size,at->pts+=at;val n=if(first){first=false;701}else size;sent+=data.slice(offset until offset+n);n}
  assertEquals(frame.toList(),sent);assertEquals(listOf<Long?>(64_000_000L,64_000_000L),pts)
  // More than the queue holds drops the oldest whole frame.
  repeat(10){q.enqueue(ByteArray(1792),1,it*32_000_000L)}
  assertEquals(9*1792,q.queuedBytes);assertEquals(1792L,q.droppedBytes)
  // The preroll trim drops whole sync frames only.
  q.discardBeforePts(70_000_000);assertEquals(32_000_000L*3,q.firstPtsNs())
 }
 @Test fun theNegotiatedSoundPicksTheTrackFormat(){
  // Channels and codec: channel mask and encoding.
  assertEquals(android.media.AudioFormat.CHANNEL_OUT_STEREO to android.media.AudioFormat.ENCODING_PCM_16BIT,AudioStream().let{it.channelMask to it.encoding})
  assertEquals(android.media.AudioFormat.CHANNEL_OUT_5POINT1 to android.media.AudioFormat.ENCODING_PCM_16BIT,AudioStream(6).let{it.channelMask to it.encoding})
  assertEquals(android.media.AudioFormat.CHANNEL_OUT_7POINT1_SURROUND to android.media.AudioFormat.ENCODING_PCM_16BIT,AudioStream(8,"raw_pcm").let{it.channelMask to it.encoding})
  assertEquals(android.media.AudioFormat.CHANNEL_OUT_5POINT1 to android.media.AudioFormat.ENCODING_AC3,AudioStream(6,"ac3").let{it.channelMask to it.encoding})
  assertEquals(android.media.AudioFormat.ENCODING_E_AC3,AudioStream(6,"eac3").encoding)
  // The reply: an older host names neither field and plays stereo PCM.
  assertEquals(AudioStream(2,"raw_pcm"),AudioStream.fromReply(org.json.JSONObject("{}")))
  assertEquals(AudioStream(2,"opus"),AudioStream.fromReply(org.json.JSONObject("""{"audio_codec":"opus"}""")))
  assertEquals(AudioStream(8,"opus"),AudioStream.fromReply(org.json.JSONObject("""{"audio_codec":"opus","audio_channels":8}""")))
  assertEquals(AudioStream(6,"ac3"),AudioStream.fromReply(org.json.JSONObject("""{"audio_codec":"ac3","audio_channels":6}""")))
  assertThrows(IllegalArgumentException::class.java){AudioStream(4)}
  assertThrows(IllegalArgumentException::class.java){AudioStream(2,"flac")}
 }
}
