package app.mygs.receiver

import android.annotation.SuppressLint
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder

/**
 * This device's microphone for the game on the host (Settings' Microphone, off by default): 20 ms
 * frames of mono 48 kHz PCM handed to [sink], which the bridge sends as Opus voice. Recording
 * starts only when [wanted] holds: the setting is on, RECORD_AUDIO is granted and the host lists
 * `microphone-v1`; an older host is never sent a frame.
 */
class MicrophoneCapture(private val sink:(ShortArray)->Unit) {
 companion object {
  const val RATE=48_000
  /** Samples of one frame; the bridge refuses any other length. */
  const val FRAME=960
  fun wanted(setting:Boolean,granted:Boolean,hostLists:Boolean)=setting&&granted&&hostLists
 }
 @Volatile private var running=false
 private var thread:Thread?=null
 val active get()=running
 /** False when this device has no usable microphone. Call only with RECORD_AUDIO granted. */
 @SuppressLint("MissingPermission")
 @Synchronized fun start():Boolean {
  if(running)return true
  val size=maxOf(AudioRecord.getMinBufferSize(RATE,AudioFormat.CHANNEL_IN_MONO,AudioFormat.ENCODING_PCM_16BIT),FRAME*2*4)
  val record=try{AudioRecord(MediaRecorder.AudioSource.VOICE_COMMUNICATION,RATE,AudioFormat.CHANNEL_IN_MONO,AudioFormat.ENCODING_PCM_16BIT,size)}catch(_:Exception){return false}
  if(record.state!=AudioRecord.STATE_INITIALIZED){record.release();return false}
  running=true
  thread=Thread({
   try{
    record.startRecording()
    val frame=ShortArray(FRAME)
    while(running){
     var filled=0
     while(running&&filled<FRAME){val read=record.read(frame,filled,FRAME-filled);if(read<=0){running=false}else filled+=read}
     if(filled==FRAME)sink(frame.copyOf())
    }
   }catch(_:Exception){}
   finally{running=false;runCatching{record.stop()};record.release()}
  },"mygs-microphone").also{it.start()}
  return true
 }
 @Synchronized fun stop(){running=false;thread?.join(500);thread=null}
}
