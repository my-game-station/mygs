package app.mygs.core.library

import app.mygs.core.group.GroupWords
import org.json.JSONObject
import app.mygs.core.panel.pageString
import app.mygs.core.panel.pageLong

/**
 * What a library cover shows besides its art, ported from the desktop: the origin
 * and the job status.
 */

/** One job from the paired host's `GET /mygs/v1/jobs` view. */
data class GameJob(
 val kind:String,val store:String,val gameId:String,val state:String,val status:String,
 val reason:String,val fix:String,val fraction:Float?,val updated:Double,val order:Long,
 val id:String="",
 val category:String="",
 val stage:TvJobStage?=null,
 val extension:TvJobExtension?=null,
 val lastErrorCode:String?=null,
 val title:String?=null,
 val done:Long?=null,
 val total:Long?=null,
 /** Transfer speed and time left while running (bytes per second, seconds); null when the host sends none. */
 val rate:Long?=null,
 val eta:Long?=null,
 /** The host's plain step ("Signing in to Steam") while the job has not moved data yet or waits to retry. */
 val step:String?=null,
 /** What the host lets this device do with the job; null from a host before it. */
 val may:JobMay?=null,
){
 val displayTitle:String? get()=extension?.label?.takeIf{it.isNotBlank()}?:title?.takeIf{it.isNotBlank()}
}

/** [resume] covers Resume and Retry. Whether the job's phase allows them is not said here. */
data class JobMay(val resume:Boolean,val pause:Boolean)
data class TvJobStage(val index:Int,val count:Int,val word:String,val unit:String?,val message:String?)
data class TvJobExtension(val item:String,val label:String,val game:String?,val resumable:Boolean=false)

/** The host's fixed step labels (`mygs_store_contract::steps`); anything else is dropped. */
val JOB_STEPS=setOf("Starting download","Signing in to Steam","Waiting for Steam","Preparing","Queued","Checking files","Finishing","Setting up Steam","Moving progress")
/** The step a job shows with a spinner, only while it is queued, running or waiting to retry (desktop jobs.ts `jobStep`). */
fun GameJob.jobStep():String?=step?.takeIf{state=="queued"||state=="running"||state=="waiting_retry"}

private val FINISHED=setOf("completed","failed","cancelled")
fun GameJob.isFinished():Boolean=state in FINISHED

internal val ACTIVE=setOf("queued","running","waiting_retry","paused_by_user","paused_while_playing","needs_owner")
private val TRANSFER_KINDS=setOf("download","update","verify","repair","tool_install","extension-install","extension")

/** Which jobs get the Downloading filter and the cover's transfer animation. */
fun GameJob.isDownloadTransfer():Boolean=category=="downloads"&&kind in TRANSFER_KINDS

fun parseJobs(body:String):List<GameJob> {
 val list=JSONObject(body).optJSONArray("jobs")?:return emptyList()
 return (0 until minOf(list.length(),500)).mapNotNull{i->
  val j=list.optJSONObject(i)?:return@mapNotNull null
  val phase=j.optJSONObject("phase")?:JSONObject()
  val p=j.optJSONObject("progress")
  val fraction=p?.let{
   if(!it.isNull("fraction")&&it.has("fraction"))it.optDouble("fraction")
   else if(!it.isNull("done")&&!it.isNull("total")&&it.optDouble("total")>0)it.optDouble("done")/it.optDouble("total") else null
  }?.takeIf{it.isFinite()}?.coerceIn(0.0,1.0)?.toFloat()
  GameJob(j.optString("kind"),j.optString("store"),j.pageString("game_id").orEmpty(),
   phase.optString("state"),j.optString("status"),phase.optString("reason"),phase.optString("fix"),fraction,
   j.optDouble("updated",0.0),j.optLong("order"),j.optString("id"),
   category=j.optString("category"),
   stage=j.optJSONObject("stage")?.let{
    TvJobStage(it.optInt("index"),it.optInt("count"),it.optString("word"),it.pageString("unit"),it.pageString("message"))
   },
   extension=j.optJSONObject("extension")?.let{
    TvJobExtension(it.optString("item"),it.optString("label"),it.pageString("game"),it.optBoolean("resumable"))
   },
   lastErrorCode=j.pageString("last_error_code"),
   title=j.pageString("title"),
   done=p?.pageLong("done"),
   total=p?.pageLong("total"),
   rate=p?.positive("bytes_per_second"),
   eta=p?.positive("eta_seconds"),
   step=(j.pageString("step")?:p?.pageString("step"))?.takeIf{it in JOB_STEPS},
   may=j.optJSONObject("may")?.let{JobMay(it.optBoolean("resume",true),it.optBoolean("pause",true))},
  )
 }
}

private fun JSONObject.positive(key:String)=optDouble(key).takeIf{it.isFinite()&&it>=0}?.toLong()

/** Store ids compared without case or punctuation; Epic is listed as "epic" or "epicgames". */
fun storeKey(id:String)=id.lowercase().filter{it.isLetterOrDigit()}.let{if(it.startsWith("epic"))"epic" else it}

/**
 * The store's own game id: the host keys a store job `<store>:<id>` (store_ops.rs `job_game`, the Steam and Epic
 * services), while the library sends the bare `source_id`. A bare id is taken as it is.
 */
fun jobSourceId(job:GameJob):String {
 val prefix=job.gameId.substringBefore(':',"")
 return if(prefix.isNotEmpty()&&storeKey(prefix)==storeKey(job.store))job.gameId.substringAfter(':') else job.gameId
}

/** Whether [job] is for [game]: an extension job by its library game id, a store job by store and the store's game id. */
fun jobMatches(job:GameJob,game:Game):Boolean=when{
 job.kind=="extension"||job.category=="game"->job.extension?.game==game.id
 else->game.sourceId.isNotEmpty()&&storeKey(job.store)==storeKey(game.store?:game.source)&&jobSourceId(job)==game.sourceId
}

/** From the game's host, the newest unfinished job for this copy, else its newest if it failed. */
fun jobFor(game:Game,jobs:List<GameJob>):GameJob? {
 val matching=jobs.filter{(it.category=="downloads"||it.category=="game")&&jobMatches(it,game)}.sortedWith(compareByDescending<GameJob>{it.updated}.thenByDescending{it.order})
 // An uninstall refused because the game was already gone is not a failure to keep showing.
 return matching.firstOrNull{!it.isFinished()}?:matching.firstOrNull()?.takeIf{it.state=="failed"&&!it.alreadyUninstalled()}
}

/** [jobFor] for many games of one host: its jobs are sorted out once. */
class JobIndex(private val jobs:List<GameJob>) {
 /** The newest unfinished job of one game and its newest one, by place in the host's list, which settles a tie. */
 private class Of(var open:Int=-1,var newest:Int=-1)
 private val byGame=HashMap<String,Of>()
 private val byStore=HashMap<String,Of>()
 private val stores=HashMap<String,String>()
 init{
  jobs.forEachIndexed{i,j->
   if(j.category!="downloads"&&j.category!="game")return@forEachIndexed
   val of=if(j.kind=="extension"||j.category=="game")byGame.getOrPut(j.extension?.game?:return@forEachIndexed){Of()} else byStore.getOrPut("${store(j.store)}:${jobSourceId(j)}"){Of()}
   of.newest=newer(of.newest,i)
   if(!j.isFinished())of.open=newer(of.open,i)
  }
 }
 private fun store(id:String)=stores.getOrPut(id){storeKey(id)}
 private fun newer(a:Int,b:Int):Int {
  if(a<0||b<0)return maxOf(a,b)
  val order=compareValuesBy(jobs[a],jobs[b],{it.updated},{it.order})
  return if(order!=0)(if(order>0)a else b) else minOf(a,b)
 }
 fun of(game:Game):GameJob? {
  val own=byGame[game.id]
  val sold=if(game.sourceId.isEmpty())null else byStore["${store(game.store?:game.source)}:${game.sourceId}"]
  if(own==null&&sold==null)return null
  val open=newer(own?.open?:-1,sold?.open?:-1)
  if(open>=0)return jobs[open]
  return jobs[newer(own?.newest?:-1,sold?.newest?:-1)].takeIf{it.state=="failed"&&!it.alreadyUninstalled()}
 }
}

enum class Tone { RUNNING, QUEUED, PAUSED, FAILED }
/** [busy]: a step label shows, with a spinner beside it and no percent text; the bar and sweep keep the real fraction. */
data class CoverStatus(val label:String,val percent:Int?,val tone:Tone,val busy:Boolean=false)

fun coverStatus(job:GameJob):CoverStatus {
 val tone=when(job.state){
  "failed","needs_owner"->Tone.FAILED
  "queued","waiting_retry"->Tone.QUEUED
  "paused_by_user","paused_while_playing"->Tone.PAUSED
  else->Tone.RUNNING
 }
 val stageWord=job.stage?.word?.takeIf{it.isNotBlank()}
 val status=job.status.takeIf{it.isNotBlank()}
 // An uninstall in progress says so with the spinner.
 val removing=job.kind=="uninstall"&&!job.isFinished()&&job.state!="needs_owner"
 val step=job.jobStep()?:"Uninstalling".takeIf{removing}
 val label=step?:when(job.state){
  "failed"->if(job.lastErrorCode=="update-required")"Update required" else "Failed"
  "needs_owner"->status?:"Needs you"
  "waiting_retry"->status?:"Retrying"
  "paused_by_user","paused_while_playing"->status?:"Paused"
  "queued"->status?:"Queued"
  "running"->stageWord?:status?:if(job.category=="downloads")"Downloading" else "Running"
  "completed"->status?:"Completed"
  "cancelled"->status?:"Cancelled"
  else->job.status
 }
 return CoverStatus(label,if(tone==Tone.QUEUED)null else job.fraction?.let{Math.round(it*100)},tone,step!=null)
}

/** The generic line of a failed uninstall (desktop jobs.ts `UNINSTALL_FAILED`). */
const val UNINSTALL_FAILED="Couldn't uninstall"
/** Why an uninstall failed, by its typed code; any other or no code is the generic line, never the host's message. */
fun uninstallFailureText(code:String?,store:String):String {
 val client=sourceName(store).ifEmpty{"its store"}
 return when(code){
  "game-running","busy"->"Close the game first"
  "not-installed"->"Already uninstalled"
  "uninstall-by-client"->"Uninstall it in $client"
  "client-required"->"$client is needed to uninstall this"
  "conflict"->"$client closed, try again"
  "installation-changed"->"Open $client to remove it"
  "remote-uninstall-off"->GroupWords.refusal(code,null,null)
  else->UNINSTALL_FAILED
 }
}
/** An uninstall the host refused because the game was already gone: not a failure. */
fun GameJob.alreadyUninstalled()=kind=="uninstall"&&lastErrorCode=="not-installed"
/** Whether [game]'s copy is being uninstalled: [asked] here and still installed, or [job] is its unfinished uninstall. */
fun uninstalling(game:Game,job:GameJob?,asked:Boolean)=(asked&&game.installed)||(job?.kind=="uninstall"&&!job.isFinished())

/** The reason line of an uninstall that failed or waits for the owner, else null. */
fun uninstallFailure(job:GameJob?):String?=
 job?.takeIf{it.kind=="uninstall"&&!it.alreadyUninstalled()&&(it.state=="failed"||it.state=="needs_owner")}?.let{uninstallFailureText(it.lastErrorCode,it.store)}

/** Controls the job's kind, category and current phase support, less what the host does not let this device do. */
data class JobActions(val toggle:String?,val cancel:Boolean)
fun coverJobActions(job:GameJob):JobActions {
 val a=phaseActions(job)
 val refused=if(a.toggle=="Pause")job.may?.pause==false else job.may?.resume==false
 return if(refused)a.copy(toggle=null) else a
}
private fun phaseActions(job:GameJob):JobActions {
 // Uninstall is never retried: the game keeps its Uninstall in Maintenance.
 if(job.kind=="uninstall")return JobActions(null,!job.isFinished())
 // An extension job retries through the host's paired retry (a new plan); only a resumable one pauses (jobs.ts jobActions).
 if(job.kind=="extension"){
  if(job.state=="failed"||job.state=="cancelled")return JobActions("Retry",false)
  if(job.extension?.resumable!=true)return JobActions(null,job.state in ACTIVE)
 }
 else if(job.category!="downloads"&&job.category!="background")return JobActions(null,false)
 return when(job.state){
  "queued","running","waiting_retry"->JobActions("Pause",true)
  "paused_by_user"->JobActions("Resume",true)
  "needs_owner"->JobActions("Retry",true)
  "paused_while_playing"->JobActions(null,true)
  "failed","cancelled"->JobActions("Retry",false)
  else->JobActions(null,false)
 }
}

/** The two answers of "Cancel X?": the one that keeps the work never says "Cancel", which is what the other one does. */
data class CancelWords(val keep:String,val cancel:String)
fun cancelWords(job:GameJob)=when(job.kind){
 "download","tool_install"->CancelWords("Keep downloading","Cancel download")
 "update"->CancelWords("Keep going","Cancel update")
 "verify"->CancelWords("Keep going","Cancel verification")
 "repair"->CancelWords("Keep going","Cancel repair")
 "import"->CancelWords("Keep going","Cancel import")
 "move"->CancelWords("Keep going","Cancel move")
 "cloud_upload"->CancelWords("Keep going","Cancel upload")
 "uninstall"->CancelWords("Keep going","Cancel uninstall")
 "extension-install"->CancelWords("Keep going","Cancel install")
 else->CancelWords("Keep going","Cancel")
}

/** The Downloads screen's controls for a job, as feature route actions. */
fun jobActions(job: GameJob): List<String> {
    // A failed or cancelled job is retried from here, as on the game page and the desktop.
    if (job.category !in setOf("downloads", "background")) return emptyList()
    val actions = coverJobActions(job)
    if (job.kind == "extension-install") return if (actions.cancel) listOf("cancel") else emptyList()
    return buildList {
        when (actions.toggle) {
            "Pause" -> add("pause")
            "Resume", "Retry" -> add("resume")
        }
        if (actions.cancel) add("cancel")
    }
}

/**
 * A title with several copies (titles.ts `titleMarker`): one store on several hosts reads
 * "N hosts"; otherwise up to two store marks and "+N" for the copies beyond them.
 */
data class Marker(val sources:List<String>,val label:String)
/** What stands on a cover's corner: the marks of up to two different sources, and how many copies more there are beside two; [ground] under them only then. */
data class CoverMarks(val sources:List<String>,val more:String,val ground:Boolean)
fun coverMarks(t:Title,shown:Game):CoverMarks {
 val m=titleMarker(t)?:return CoverMarks(listOf(shown.source),"",false)
 // Several copies from one store are one mark: which devices have them is on the game's page.
 return if(m.sources.size<2)CoverMarks(m.sources,"",false) else CoverMarks(m.sources,m.label,true)
}
fun titleMarker(t:Title):Marker? {
 if(t.copies.size<2)return null
 val sources=t.copies.map{it.source}.distinct()
 val hosts=t.copies.map{it.hostId}.distinct().size
 if(sources.size==1&&hosts>1)return Marker(sources,"$hosts hosts")
 val shown=sources.take(2)
 val more=t.copies.size-shown.size
 return Marker(shown,if(more>0)"+$more" else "")
}
