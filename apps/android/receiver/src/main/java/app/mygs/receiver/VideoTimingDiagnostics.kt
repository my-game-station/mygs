package app.mygs.receiver

import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReferenceArray

/** Observation only. All methods except rendered() are receiver-worker confined.
 * rendered() has one producer: the playback's own codec callback thread. Its bounded
 * SPSC ring never waits, locks, logs, or touches playback decisions. Timestamps are
 * Android's frame-render notification, not a measurement of panel scanout. */
internal class VideoTimingDiagnostics(private val capacity:Int=256) {
 data class Metric(val count:Long,val meanNs:Long,val maxNs:Long){
  /** The window's mean in microseconds; null when it measured nothing. */
  fun meanUs():Long?=if(count>0)meanNs/1000 else null
 }
 data class Summary(val decoded:Metric,val lead:Metric,val audioDelay:Metric,val presented:Metric,
  val surface:Metric,val scheduleError:Metric,val pending:Int,val evicted:Long,val cleared:Long,
  val unmatched:Long,val untrackedOutputs:Long,val callbackOverflow:Long,
  /** Frames handed to the surface that a newer frame replaced before a refresh showed them. */
  val superseded:Long=0,
  /** Frames admitted with no decoder output yet (input queue plus decoder): now and the window's peak. */
  val decoding:Int=0,val maxDecoding:Int=0,
  /** Each decoder and presentation drop of the window with its cause. */
  val drops:List<DropEvent> =emptyList())
 private class Samples {
  private var count=0L;private var total=0L;private var maximum=Long.MIN_VALUE
  fun add(ns:Long){count++;total+=ns;maximum=maxOf(maximum,ns)}
  fun take():Metric {val value=Metric(count,if(count==0L)0 else total/count,if(count==0L)0 else maximum);count=0;total=0;maximum=Long.MIN_VALUE;return value}
 }
 private data class Frame(val admittedNs:Long,var outputNs:Long?=null,var scheduledNs:Long=0,var decoderId:Long=0)
 private data class Rendered(val ptsUs:Long,val timeNs:Long,val decoderId:Long)
 init {require(capacity>0)}
 private val pending=LinkedHashMap<Long,Frame>()
 private val callbacks=AtomicReferenceArray<Rendered?>(capacity)
 private val read=AtomicLong();private val write=AtomicLong();private val overflow=AtomicLong()
 private val decoded=Samples();private val lead=Samples();private val audioDelay=Samples()
 private val presented=Samples();private val surface=Samples();private val scheduleError=Samples()
 private var evicted=0L;private var cleared=0L;private var unmatched=0L;private var untrackedOutputs=0L
 private var superseded=0L;private var maxDecoding=0
 private var drops=ArrayList<DropEvent>()
 private fun drop(timeNs:Long,cause:DropCause,ptsUs:Long){if(drops.size<capacity)drops.add(DropEvent(timeNs,cause,ptsUs))}
 private fun decoding()=pending.values.count{it.outputNs==null}
 fun admitted(ptsUs:Long,nowNs:Long){
  if(pending.remove(ptsUs)!=null)evicted++
  if(pending.size>=capacity){val oldest=pending.keys.iterator();oldest.next();oldest.remove();evicted++}
  pending[ptsUs]=Frame(nowNs);maxDecoding=maxOf(maxDecoding,decoding())
 }
 /** A null scheduledNs means the decoded output was intentionally dropped. */
 fun output(ptsUs:Long,nowNs:Long,scheduledNs:Long?,audioDelayNs:Long?,decoderId:Long){
  if(scheduledNs!=null)lead.add(scheduledNs-nowNs)
  if(audioDelayNs!=null)audioDelay.add(audioDelayNs)
  val frame=pending[ptsUs]
  if(frame==null){untrackedOutputs++;return}
  decoded.add(nowNs-frame.admittedNs)
  if(scheduledNs==null){pending.remove(ptsUs);drop(nowNs,DropCause.DECODER_STALL,ptsUs);return}
  frame.outputNs=nowNs;frame.scheduledNs=scheduledNs;frame.decoderId=decoderId
 }
 fun rendered(ptsUs:Long,timeNs:Long,decoderId:Long){
  val next=write.get()
  if(next-read.get()>=capacity){overflow.incrementAndGet();return}
  callbacks.set((next%capacity).toInt(),Rendered(ptsUs,timeNs,decoderId));write.set(next+1)
 }
 fun clearPending(){cleared+=pending.size;pending.clear()}
 fun snapshot():Summary {
  val end=write.get();var next=read.get()
  while(next<end){
   val slot=(next%capacity).toInt();val event=callbacks.getAndSet(slot,null)!!
   val frame=pending[event.ptsUs];val output=frame?.outputNs
   if(frame==null||output==null||frame.decoderId!=event.decoderId)unmatched++ else {
    // Render callbacks come in order, so anything older that is still waiting was never shown.
    val older=pending.entries.iterator()
    while(older.hasNext()){val entry=older.next();older.remove();if(entry.key==event.ptsUs)break;if(entry.value.outputNs!=null)superseded++ else evicted++
     drop(event.timeNs,if(entry.value.outputNs!=null)DropCause.SUPERSEDED else DropCause.DECODER_STALL,entry.key)}
    presented.add(event.timeNs-frame.admittedNs)
    surface.add(event.timeNs-output);scheduleError.add(event.timeNs-frame.scheduledNs)
   }
   next++;read.set(next)
  }
  val result=Summary(decoded.take(),lead.take(),audioDelay.take(),presented.take(),surface.take(),scheduleError.take(),pending.size,evicted,cleared,unmatched,untrackedOutputs,overflow.getAndSet(0),superseded,decoding(),maxDecoding,drops)
  evicted=0;cleared=0;unmatched=0;untrackedOutputs=0;superseded=0;maxDecoding=0;drops=ArrayList()
  return result
 }
}
