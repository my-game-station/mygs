package app.mygs.receiver

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.util.Log

/**
 * Keeps an Exynos video block clocked up while a stream plays: a hardware H.264 encoder takes a
 * few black frames a second and its output is thrown away. Samsung lowers the multimedia codec's
 * clocks for apps it does not treat as games; on a Galaxy S24 FE at 60 fps that cost about 6 ms of
 * decode on average and one frame of about 60 ms every second.
 * The approach is known from Moonlight add-ons; this is a separate implementation.
 *
 * Runs only between [start] and [close], on its own thread, so a failing encoder never touches playback.
 */
internal class DecoderKeepAwake(private val fps:Int=FPS) : AutoCloseable {
 @Volatile private var running=false
 private var thread:Thread?=null

 fun start(){
  if(running)return
  running=true
  thread=Thread({run()},"MygsDecoderKeepAwake").apply{isDaemon=true;start()}
 }

 private fun run(){
  val codec=try{MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)}catch(e:Exception){Log.w(TAG,"no encoder: ${e.message}");return}
  try{
   val format=MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC,WIDTH,HEIGHT).apply{
    setInteger(MediaFormat.KEY_COLOR_FORMAT,MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible)
    setInteger(MediaFormat.KEY_BIT_RATE,BIT_RATE)
    setInteger(MediaFormat.KEY_FRAME_RATE,fps)
    setInteger(MediaFormat.KEY_I_FRAME_INTERVAL,10)
   }
   codec.configure(format,null,null,MediaCodec.CONFIGURE_FLAG_ENCODE)
   codec.start()
   Log.i(TAG,"started ${codec.name} ${WIDTH}x$HEIGHT at $fps fps")
   val info=MediaCodec.BufferInfo()
   val interval=1_000_000_000L/fps
   val start=System.nanoTime()
   var frames=0L
   while(running){
    val input=codec.dequeueInputBuffer(0)
    if(input>=0){
     codec.getInputImage(input)?.let(::black)
     codec.queueInputBuffer(input,0,WIDTH*HEIGHT*3/2,frames*interval/1000,0)
    }
    while(true){val output=codec.dequeueOutputBuffer(info,0);if(output<0)break;codec.releaseOutputBuffer(output,false)}
    frames++
    val wait=(start+frames*interval-System.nanoTime())/1_000_000
    if(wait>0)try{Thread.sleep(wait)}catch(_:InterruptedException){break}
   }
  }catch(e:Exception){Log.w(TAG,"stopped: ${e.message}")}
  finally{runCatching{codec.stop()};runCatching{codec.release()};Log.i(TAG,"closed")}
 }

 /** Luma 16 and chroma 128: black in limited range, whatever the plane layout. */
 private fun black(image:android.media.Image){
  image.planes.forEachIndexed{i,plane->
   val value=(if(i==0)16 else 128).toByte()
   val buffer=plane.buffer
   while(buffer.hasRemaining())buffer.put(value)
  }
 }

 override fun close(){running=false;thread?.interrupt();thread=null}

 companion object {
  private const val TAG="MygsKeepAwake"
  const val FPS=5
  private const val WIDTH=1280
  private const val HEIGHT=720
  private const val BIT_RATE=500_000
 }
}
