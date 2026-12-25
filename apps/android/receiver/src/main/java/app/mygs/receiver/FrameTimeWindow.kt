package app.mygs.receiver

/**
 * The last [capacity] gaps between frame-rendered notifications. Not thread safe: the caller locks.
 * The 1% low is the frame time that 99% of the window is at or under (nearest rank), as a rate.
 */
class FrameTimeWindow(private val capacity:Int=600,private val minimum:Int=30){
 init{require(capacity>0&&minimum in 1..capacity)}
 private val gaps=LongArray(capacity)
 private var count=0
 private var next=0
 private var lastNs=0L
 /** A frame rendered at [renderNs]; a time at or before the last one adds nothing. */
 fun add(renderNs:Long){
  if(lastNs>0&&renderNs>lastNs){gaps[next]=renderNs-lastNs;next=(next+1)%capacity;if(count<capacity)count++}
  lastNs=maxOf(lastNs,renderNs)
 }
 fun clear(){count=0;next=0;lastNs=0}
 /** Frame times oldest first, in milliseconds, for a graph. */
 fun framesMs():List<Double> =(0 until count).map{gaps[(next-count+it+capacity)%capacity]/1e6}
 /** 1% low in frames per second; null until [minimum] frames are held. */
 fun lowFps():Double?{
  if(count<minimum)return null
  val sorted=gaps.copyOf(count).also{it.sort()}
  val rank=Math.ceil(count*0.99).toInt()-1
  return 1e9/sorted[rank]
 }
 /** The longest frame time held, in milliseconds; null while empty. */
 fun worstMs():Double?{
  if(count==0)return null
  var worst=0L;for(i in 0 until count)worst=maxOf(worst,gaps[i])
  return worst/1e6
 }
}
