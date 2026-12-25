package app.mygs.receiver

import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger

/**
 * The `mss-audio` thread: AudioTrack writes, partial-write retries and the cushion run here at
 * urgent-audio priority. With a [source] attached the thread takes audio events from the transport
 * itself, so a worker blocked in a decoder flush or configure no longer holds new packets back; its
 * waits are then spent in the source, and control calls run between them. Without one the worker
 * hands PCM over through a bounded queue. Control calls go into that same queue, in order with the
 * packets offered around them. A failure on the thread ends the stream from the worker's next [check].
 */
internal class AudioLane(private val sink:Sink,private val maxPackets:Int=MAX_PACKETS):AutoCloseable {
 interface Sink {
  /** One packet of whole frames from [offset]; [arrivalNs] is when the worker received it. */
  fun packet(data:ByteArray,offset:Int,ptsNs:Long?,arrivalNs:Long)
  /** Writes queued PCM and reports diagnostics, [handoffDrops] among them; true while PCM the output did not take is left. */
  fun pump(handoffDrops:Long):Boolean
  /** One audio event from the [source] (tag 2, or 3 with its PTS), the thread's own array; [arrivalNs] is when it was taken. */
  fun event(packet:ByteArray,arrivalNs:Long)
  /** The thread ends: release the output. */
  fun stopped()
 }
 /** Set once the transport hands audio to this thread directly: the next event, waiting at most the given milliseconds; null when none came. */
 @Volatile var source:((Long)->ByteArray?)?=null
 private class Packet(val data:ByteArray,val offset:Int,val ptsNs:Long?,val arrivalNs:Long)
 private object Stop
 private val jobs=LinkedBlockingQueue<Any>()
 private val packets=AtomicInteger()
 @Volatile private var failure:Throwable?=null
 /** Packets refused because the thread fell [maxPackets] behind. */
 @Volatile var dropped=0L;private set
 private val thread=Thread({run()},"mss-audio").apply{isDaemon=true;start()}

 /** Hands one packet over; a [borrowed] array is copied once here, as the caller reuses it. Never blocks. */
 fun offer(data:ByteArray,offset:Int,ptsNs:Long?,arrivalNs:Long,borrowed:Boolean){
  if(packets.incrementAndGet()>maxPackets){packets.decrementAndGet();dropped++;return}
  jobs.add(if(borrowed)Packet(data.copyOfRange(offset,data.size),0,ptsNs,arrivalNs) else Packet(data,offset,ptsNs,arrivalNs))
 }
 /** Runs [action] on the audio thread after every packet offered before it; never dropped. */
 fun post(action:()->Unit){jobs.add(Runnable(action))}
 /** Rethrows a failure of the audio thread on the caller. */
 fun check(){failure?.let{throw it}}
 private fun run(){
  // A platform that refuses the priority throws; the thread then runs at default priority.
  runCatching{android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_URGENT_AUDIO)}.onFailure{android.util.Log.w("MygsPlayback","Audio thread priority refused: ${it.message}")}
  try {
   var backlog=false
   while(true){
    // With PCM the output has not taken yet, try again soon; idle, still wake for diagnostics and markers.
    val wait=if(backlog)BACKLOG_WAIT_MS else IDLE_WAIT_MS
    val from=source
    val job=if(from==null)jobs.poll(wait,TimeUnit.MILLISECONDS) else jobs.poll()
    when(job){
     Stop->return
     is Packet->{packets.decrementAndGet();sink.packet(job.data,job.offset,job.ptsNs,job.arrivalNs)}
     is Runnable->job.run()
     null->from?.invoke(wait)?.let{sink.event(it,System.nanoTime())}
    }
    backlog=sink.pump(dropped)
   }
  }catch(e:InterruptedException){
  }catch(e:Throwable){failure=e;android.util.Log.w("MygsPlayback","Audio thread failed: ${e.message}")}
  finally{runCatching{sink.stopped()}}
 }
 /** Stops the thread after the jobs already queued and waits for it to release the output, at most [CLOSE_WAIT_MS]. */
 override fun close(){
  jobs.add(Stop)
  thread.join(CLOSE_WAIT_MS)
  if(thread.isAlive){android.util.Log.w("MygsPlayback","Audio thread did not stop in $CLOSE_WAIT_MS ms");thread.interrupt()}
 }
 companion object {
  /** 32 packets of 5 ms: past the PCM queue's 100 ms age limit, so a full queue holds only audio that would expire. */
  const val MAX_PACKETS=32
  private const val BACKLOG_WAIT_MS=1L
  private const val IDLE_WAIT_MS=20L
  private const val CLOSE_WAIT_MS=1000L
 }
}
