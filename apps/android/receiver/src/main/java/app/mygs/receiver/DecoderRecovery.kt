package app.mygs.receiver

/**
 * The steps a failing decoder climbs, one per failure: flush, restart (reset and configure the same
 * codec), recreate it, move to a software decoder, then give up. Every step also waits for and asks
 * for a key frame. Enough good output in a row starts the climb again from the bottom. Input with no
 * output for [stallNs] is a failure too, while input keeps coming (gaps under [quietNs]): on a still
 * screen a decoder may hold its last frame until the next one. A healthy stream never reaches any of this.
 */
internal class DecoderRecovery(private val stallNs:Long=5_000_000_000L,private val healthyOutputs:Int=300,private val quietNs:Long=1_000_000_000L){
 enum class Step{FLUSH,RESTART,RECREATE,SOFTWARE,GIVE_UP}
 private var level=0
 private var outputs=0
 private var waitingSince:Long?=null
 private var lastInput=0L
 /** The highest step this stream needed, null when none. */
 var worst:Step?=null;private set

 fun input(nowNs:Long){if(waitingSince==null||nowNs-lastInput>=quietNs)waitingSince=nowNs;lastInput=nowNs}
 fun output(){waitingSince=null;if(level>0&&++outputs>=healthyOutputs){level=0;outputs=0}}
 /** A flush or a new stream: input before it never comes out. */
 fun flushed(){waitingSince=null}
 fun stalled(nowNs:Long)=waitingSince?.let{nowNs-it>=stallNs&&nowNs-lastInput<quietNs}==true
 /**
  * A failure was met and no output came since, while input still flows: the next step is at most [stallNs] away.
  * The stall watchdog waits meanwhile; a decoder that stops taking input lets it run again.
  */
 fun climbing(nowNs:Long)=level>0&&outputs==0&&nowNs-lastInput<stallNs+quietNs
 /** The step for this failure; [softwareLeft] is false when the decoder already is a software one. */
 fun failed(softwareLeft:Boolean):Step {
  waitingSince=null;outputs=0
  var step=Step.entries[minOf(level,Step.entries.size-1)]
  if(step==Step.SOFTWARE&&!softwareLeft)step=Step.GIVE_UP
  level++
  if(worst.let{it==null||step>it})worst=step
  return step
 }

 companion object {
  /** Whether a software decoder is worth trying for this stream: H.264 within [PlayingDisplay.SOFTWARE_CAP]. */
  fun softwarePlays(codec:String,width:Int,height:Int,fps:Int)=PlayingDisplay.SOFTWARE_CAP.let{(w,h,f)->codec=="h264"&&width<=w&&height<=h&&fps<=f}
  /** Decoders to try in order: the platform's pick, then software ones; software first once asked for. */
  fun order(preferred:String?,software:List<String>,preferSoftware:Boolean):List<String> =
   (if(preferSoftware)software+listOfNotNull(preferred) else listOfNotNull(preferred)+software).distinct()
 }
}
