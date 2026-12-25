package app.mygs.core.stream

import org.json.JSONObject
import java.text.DateFormat
import java.util.Date
import java.util.Locale

/** One side of a Cloud conflict: [saved] in unix seconds when the host knows it; [thisHost] when the host says the copy is its own. */
data class CloudSide(val saved:Long?,val bytes:Long,val thisHost:Boolean)

/** One button of a [LaunchQuestion]; the game is launched again with [id] as its launch action. */
data class QuestionChoice(val id:String,val mark:String,val label:String,val detail:String="")

/**
 * What a host asks when it refuses a launch that this device may answer: a Cloud conflict, a failed sync, or the
 * route to start the game by. Read from the refusal's typed `error` ([launchQuestion]); every text shown is picked
 * here from its codes and ids, never taken from the host's fields.
 */
/** [backup] lists the answers whose host keeps a copy of the side they replace; only those say so. */
data class LaunchQuestion(val code:String,val reason:String,val actions:List<String>,val local:CloudSide?=null,val remote:CloudSide?=null,val account:String?=null,val backup:List<String> =emptyList()){
 val title get()=when{
  code==CONFLICT&&reason=="other_account"->"The host has progress from another account"
  code==CONFLICT->"Cloud and the host have different progress"
  code==UNAVAILABLE&&reason=="official_client_version_unsupported"->"MyGS cannot check Cloud with this Steam client version"
  code==UNAVAILABLE&&reason=="mygs_progress_unfinished"->"MyGS has unfinished Cloud progress for this game"
  code==UNAVAILABLE&&reason=="mygs_progress_close_steam"->"Close Steam to retry MyGS Cloud, or use Steam's saves"
  code==UNAVAILABLE&&reason=="download_interrupted_close_steam"->"Cloud restore was interrupted. Close Steam, then retry"
  code==UNAVAILABLE->"Cloud sync is unavailable"
  "steam-client" in actions->"MyGS could not start the game"
  else->"The game could not start"
 }
 /** The first answer replaces progress, so the question opens on Cancel (docs/design.md section 6). */
 val opensOnCancel get()=actions.firstOrNull() in REPLACES
 /** A failed backup first, then one line per side of a conflict and the account note; [host] is the name of the host the game runs on. */
 fun lines(host:String,time:(Long)->String=::shortTime)=listOfNotNull(
  BACKUP_FAILED.takeIf{reason=="conflict_preservation_failed"},
  remote?.let{"Cloud: ${sideText(it,time)}${if(it.thisHost)" · from $host" else ""}"},
  local?.let{"$host: ${sideText(it,time)}"},
  account,
 )
 /** The buttons in the host's order; Cancel is the screen's own. */
 fun choices(host:String)=actions.map{id->when(id){
  "cloud-use-remote"->QuestionChoice(id,"↓","Use Cloud",backed(id))
  "cloud-use-local"->QuestionChoice(id,"↑","Use $host",backed(id))
  "cloud-retry"->QuestionChoice(id,"↻","Retry")
  "cloud-local"->QuestionChoice(id,"▶","Play without Cloud")
  "cloud-steam"->QuestionChoice(id,"▶","Use Steam's saves")
  "steam-client"->QuestionChoice(id,"▶","Play through Steam")
  else->QuestionChoice(id,"▶","Play with MyGS")
 }}
 private fun backed(id:String)=if(id in backup)BACKUP else ""
}
private const val CONFLICT="cloud-conflict"
private const val UNAVAILABLE="cloud-unavailable"
private const val BACKUP="The other side is backed up first"
private const val BACKUP_FAILED="The backup failed, so nothing was changed."
private val SIDES=listOf("cloud-use-remote","cloud-use-local")
private val REPLACES=SIDES+"cloud-steam"
private val SYNC=listOf("cloud-retry","cloud-local","cloud-steam")
// "standalone" (Play with MyGS) is not offered: a host asks a paired device only "Play through Steam?" and refuses the other answer.
private val ROUTES=listOf("steam-client")
private val ACCOUNT=Regex("""Steam account …\d{4}""")
private val REASON=Regex("[a-z_]{1,80}")

/** Short date and time in the device's locale. */
fun shortTime(seconds:Long):String=DateFormat.getDateTimeInstance(DateFormat.SHORT,DateFormat.SHORT).format(Date(seconds*1000))

/** As the desktop's cloudSideText: the save time when known, then the size with one decimal. */
private fun sideText(side:CloudSide,time:(Long)->String):String{
 val size=if(side.bytes<1024*1024)String.format(Locale.ROOT,"%.1f KB",side.bytes/1024.0) else String.format(Locale.ROOT,"%.1f MB",side.bytes/1024.0/1024.0)
 // Each part keeps its own order in a line that runs the other way (U+2068 and U+2069).
 return listOfNotNull(side.saved?.let(time),size).joinToString(" · "){"\u2068$it\u2069"}
}

private fun count(value:Any?)=(value as? Number)?.takeIf{it is Int||it is Long}?.toLong()?.takeIf{it>=0}
private fun side(o:JSONObject?)=CloudSide(count(o?.opt("saved")),count(o?.opt("bytes"))?:0,o?.opt("device")=="this host")

/**
 * The question in a refused launch's `error`, or null when there is none to ask: an older host (words only, or a
 * typed error without actions) or no action this app knows. Unknown ids and keys are ignored; the order is the host's.
 */
fun launchQuestion(error:JSONObject?):LaunchQuestion?{
 if(error==null)return null
 val code=error.opt("code") as? String?:return null
 val allowed=when(code){CONFLICT->SIDES+SYNC;UNAVAILABLE->SYNC;else->ROUTES}
 val list=error.optJSONArray("actions")?:return null
 val actions=List(list.length()){list.opt(it) as? String}.filterNotNull().filter{it in allowed}.distinct()
 if(actions.isEmpty())return null
 val reason=(error.opt("reason") as? String)?.takeIf(REASON::matches).orEmpty()
 val choice=error.optJSONObject("choice")?.takeIf{code==CONFLICT}
 return LaunchQuestion(if(code==CONFLICT||code==UNAVAILABLE)code else "route",reason,actions,choice?.let{side(it.optJSONObject("local"))},choice?.let{side(it.optJSONObject("remote"))},
  (choice?.opt("account") as? String)?.takeIf(ACCOUNT::matches),
  error.optJSONArray("backup")?.let{b->List(b.length()){b.opt(it) as? String}.filterNotNull().filter{it in SIDES}}.orEmpty())
}
