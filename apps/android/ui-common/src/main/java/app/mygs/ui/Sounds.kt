package app.mygs.ui

import android.content.Context
import android.media.AudioAttributes
import android.media.SoundPool
import android.os.Handler
import android.os.Looper
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.PI
import kotlin.math.exp
import kotlin.math.sin
import kotlinx.coroutines.Dispatchers
import kotlin.coroutines.EmptyCoroutineContext

enum class Cue { NAVIGATE, CONFIRM, BACK, PAGE, ERROR }

/**
 * Short exponential blip cues (docs/design.md section 10), synthesized once into the cache
 * folder and played from a small SoundPool. Released while a game plays.
 */
class Sounds(private val context:Context) {
 private var pool:SoundPool?=null
 private var ids=IntArray(Cue.entries.size)
 private var wanted=false
 private var opening=false
 @Volatile var enabled=true
 /** 0 to 1. */
 @Volatile var volume=0.8f

 // The activity owns playback on Main; a pending load can be reused if it becomes visible again.
 fun open(){
  wanted=true
  if(pool!=null||opening)return
  opening=true
  val main=Handler(Looper.getMainLooper())
  Dispatchers.IO.dispatch(EmptyCoroutineContext){
   val loaded=runCatching{
    val folder=File(context.cacheDir,"cues-v1").apply{mkdirs()}
    val created=SoundPool.Builder().setMaxStreams(3).setAudioAttributes(
     AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_GAME).setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION).build()).build()
    created to IntArray(Cue.entries.size){i->
     val cue=Cue.entries[i]
     // A cue that cannot be written (a full cache) is silent; the app goes on.
     runCatching{
      val file=File(folder,cue.name.lowercase()+".wav")
      ensureCue(file,cue)
      created.load(file.path,1)
     }.getOrDefault(0)
    }
   }.getOrNull()
   main.post{
    opening=false
    if(loaded!=null){
     if(wanted){pool=loaded.first;ids=loaded.second}
     else loaded.first.release()
    }
   }
  }
 }
 fun release(){wanted=false;pool?.release();pool=null}
 fun play(cue:Cue){
  if(!enabled)return
  val v=volume.coerceIn(0f,1f)
  pool?.play(ids[cue.ordinal],v,v,1,0,1f)
 }

 companion object {
  const val RATE=44100
  /** A tone sweep from [from] to [to] Hz with an exponential decay. */
  internal fun blip(from:Double,to:Double,ms:Int,decay:Double,gain:Double):ShortArray {
   val n=RATE*ms/1000;var phase=0.0
   return ShortArray(n){i->
    val t=i.toDouble()/n
    phase+=2*PI*(from+(to-from)*t)/RATE
    val attack=minOf(1.0,i/(RATE*0.002))
    (sin(phase)*exp(-decay*t)*attack*gain*Short.MAX_VALUE).toInt().toShort()
   }
  }
  internal fun ensureCue(file:File,cue:Cue,synthesize:(Cue)->ShortArray=::samples){
   if(file.length()==44L+RATE*duration(cue)/1000*2)return
   // A unique temporary file lets two activities prepare the same cue safely.
   val part=File.createTempFile(file.name,".part",file.parentFile)
   try{part.writeBytes(wav(synthesize(cue)));if(!part.renameTo(file))error("rename")}
   finally{part.delete()}
  }
  private fun duration(cue:Cue)=when(cue){
   Cue.NAVIGATE->45
   Cue.CONFIRM->110
   Cue.BACK->100
   Cue.PAGE->80
   Cue.ERROR->180
  }
  internal fun samples(cue:Cue):ShortArray {
   val ms=duration(cue)
   return when(cue){
    Cue.NAVIGATE->blip(1500.0,1700.0,ms,6.0,0.45)
    Cue.CONFIRM->blip(880.0,1760.0,ms,4.0,0.6)
    Cue.BACK->blip(1100.0,550.0,ms,4.5,0.55)
    Cue.PAGE->blip(700.0,1000.0,ms,5.0,0.5)
    Cue.ERROR->blip(240.0,180.0,ms,3.0,0.7)
   }
  }
  /** 16-bit mono PCM WAV. */
  internal fun wav(pcm:ShortArray):ByteArray {
   val data=pcm.size*2
   val b=ByteBuffer.allocate(44+data).order(ByteOrder.LITTLE_ENDIAN)
   b.put("RIFF".toByteArray()).putInt(36+data).put("WAVE".toByteArray())
   b.put("fmt ".toByteArray()).putInt(16).putShort(1).putShort(1).putInt(RATE).putInt(RATE*2).putShort(2).putShort(16)
   b.put("data".toByteArray()).putInt(data)
   pcm.forEach{b.putShort(it)}
   return b.array()
  }
 }
}
