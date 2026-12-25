package app.mygs.core.stream

/**
 * Where a launch is, as the host says it (launch-preparation-v2): the steps this launch goes through, the current
 * one and its note. The host owns the rules; this keeps them against a late or unknown word: only known steps, the
 * step never moves back. An older host sends the phase alone, which shows as its word with no bar.
 */
data class LaunchSteps(val phase:String="starting",val stages:List<String> =emptyList(),val stage:String?=null,val note:String?=null,
 /** A store update's progress, 0 to 1, while the launch prepares (launch-update-progress-v1). */
 val progress:Double?=null){
 enum class Step{DONE,CURRENT,PENDING}

 /** This launch after the host's next word; [stage], [stages] and [note] are null from an older host. */
 fun next(phase:String,stage:String?,stages:List<String>?,note:String?,progress:Double?=null):LaunchSteps{
  val known=stages?.filter{it in LABELS}?.distinct().orEmpty()
  val forward=stage!=null&&stage in LABELS&&(this.stage==null||ORDER.indexOf(stage)>ORDER.indexOf(this.stage))
  return LaunchSteps(phase,known.ifEmpty{this.stages},if(forward)stage else this.stage,note?.takeIf{it==SLOW||it==REPEAT},
   progress?.takeIf{phase=="preparing"&&it in 0.0..1.0})
 }

 /**
  * This launch while the screen's bar is still at [step]: the bar walks up to the host's step, never past it, and the
  * host's note waits for its own step. An update's progress and Playing show at once.
  */
 fun shownAt(step:String?):LaunchSteps=
  if(progress!=null||stage==PLAYING||ORDER.indexOf(step)>=ORDER.indexOf(stage))this else copy(stage=step,note=null)
 /** The step the bar goes to after [step] on its way to the host's. */
 fun after(step:String?):String? = stages.firstOrNull{ORDER.indexOf(it)>ORDER.indexOf(step)}?:stage

 /** The bar: one segment per step before the game plays, empty for an older host. */
 val segments:List<Step> get(){
  val at=ORDER.indexOf(stage)
  return stages.filter{it!=PLAYING}.map{val i=ORDER.indexOf(it);if(at<0||i>at)Step.PENDING else if(i==at)Step.CURRENT else Step.DONE}
 }

 /** The one status line, in English: the screens' catalogue translates it. */
 val text:String get(){
  progress?.let{return "Updating ${(it*100).toInt()}%"}
  val label=LABELS[stage]?:return if(phase=="preparing")"Preparing" else "Starting"
  return when(note){SLOW->"$label · Slow to answer";REPEAT->"$label again";else->label}
 }

 companion object {
  private const val SLOW="slow"
  private const val REPEAT="repeat"
  private const val PLAYING="playing"
  /** The steps in launch order (core/src/log.rs LAUNCH_STAGES) with their labels. */
  private val LABELS=linkedMapOf("checking" to "Checking","starting_steam" to "Starting Steam","signing_in" to "Signing in",
   "installing_requirements" to "Installing requirements","syncing_saves" to "Syncing saves","starting_game" to "Starting game",PLAYING to "Playing")
  private val ORDER=LABELS.keys.toList()
 }
}
