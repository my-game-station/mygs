package app.mygs.core.library

import app.mygs.core.group.GroupWords
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/** The game page's rules every receiver shares (FEATURES.md 13b); each screen draws them its own way. */

/** The first button on a game page. BACK when the copy shown can neither play nor install. */
enum class MainAction { RESUME, PLAY, INSTALL, BACK }

fun mainAction(game:Game,online:Boolean):MainAction = when {
 game.running->MainAction.RESUME
 game.ready&&online->MainAction.PLAY
 // A game waiting for an input or its setup is set up on its host: there is nothing to download.
 !game.installed&&!game.needsSetup&&online&&game.sourceId.isNotEmpty()->MainAction.INSTALL
 else->MainAction.BACK
}

/** Whether this receiver can offer Close game. */
fun canCloseGame(game:Game):Boolean=game.running

/** The play record's statuses and their names, as on the desktop (playRecord.ts). */
val PLAY_STATUSES=mapOf("backlog" to "Backlog","playing" to "Playing","beaten" to "Beaten","completed" to "Completed","dropped" to "Dropped")

/** Play time in words, as on the desktop: "under a minute", "45 min", "3 h", "12 h 5 min". */
fun playTime(secs:Long):String {
 val minutes=secs/60;val hours=minutes/60;val rest=minutes%60
 return when {
  secs<60->"under a minute"
  hours==0L->"$minutes min"
  rest==0L->"$hours h"
  else->"$hours h $rest min"
 }
}

/** The host's play record of the copy shown: its play time and status; null when it has neither. */
fun playLine(game:Game):String? = listOfNotNull(
 game.playSecs.takeIf{it>0}?.let{"Play time ${playTime(it)}"},PLAY_STATUSES[game.playStatus],
).joinToString("  ·  ").ifEmpty{null}

/** The facts and the play record as one line, for the Shelf: [factsLine] then [playLine]; empty when it has neither. */
fun factsRow(game:Game):String = listOfNotNull(factsLine(game.facts).ifEmpty{null},playLine(game)).joinToString("  ·  ")

/** Where the copy shown is, only when it is not simply ready to play: Playing on, offline, not installed. */
fun titleLine(game:Game,hostName:String?,online:Boolean):String? {
 val on=hostName?:"a host"
 return when {
  game.isPlaying->"Playing on $on"
  game.ready&&!online->"$on is offline"
  game.ready->if(game.storeUpdate)"Update available" else null
  game.installed->"Installed on $on"
  game.installState=="not_built"->"Needs setup on $on"
  else->stateWord(game)?:"Not installed"
 }
}

/** What the host says of an extension game beyond installed or not (protocol 3), as on the desktop. */
fun stateWord(game:Game):String? = when {
 game.installState=="needs_input"&&game.needs.isNotEmpty()->"Needs ${game.needs}"
 game.installState=="not_built"->"Not built"
 game.updateAvailable.isNotEmpty()||game.storeUpdate->"Update available"
 else->null
}

/** The Play button's word: a game played on its host moves here; a store update runs first. */
fun playWord(game:Game):String = if(if(game.nowKnown)game.now?.yours==false else game.playedOnHost)"Play here" else if(game.storeUpdate&&!game.running)"Update and play" else "Play"

/** A copy's state in the Variants list. */
fun variantStatus(c:Game,job:GameJob?,online:Boolean):String = when {
 c.isPlaying->"Playing"
 job!=null->coverStatus(job).label
 c.installed&&!online->"Offline"
 c.ready->stateWord(c)?:"Ready"
 c.installed->stateWord(c)?:"Setup needed"
 else->stateWord(c)?:"Not installed"
}

/** What the page says once the host answered a download; [install] keeps the phone's Install wording until its page gets Download. */
fun installNote(ok:Boolean,hostName:String?,install:Boolean=false,code:String?=null):String {
 // The owner turned remote installs off on that host: said by the code, never the host's message.
 if(!ok&&code=="remote-install-off")return GroupWords.refusal(code,hostName,null)
 val (ing,noun)=if(install)"Installing" to "install" else "Downloading" to "download"
 return if(ok)"$ing on ${hostName?:"the host"}" else "${hostName?:"The host"} could not start the $noun"
}

/** The job the page shows: only one Downloads lists, as the desktop's listedInDownloads (a game-category job keeps Download). */
fun pageJob(job:GameJob?)=job?.takeIf{it.id.isNotEmpty()&&(it.category=="downloads"||it.category=="background")}
 // A finished uninstall takes no button: the game keeps Download or Play, and its reason shows as a line.
 ?.takeUnless{it.kind=="uninstall"&&it.isFinished()}

/**
 * The page's controls for the copy's listed job, as the desktop's HeroActions.svelte: the toggle (Pause, Resume or Retry;
 * none for an extension-install) and Cancel. An installed copy keeps Play and gets only the toggle.
 */
fun pageJobActions(job:GameJob,installed:Boolean):JobActions {
 val a=coverJobActions(job)
 return JobActions(a.toggle.takeIf{job.kind!="extension-install"},a.cancel&&!installed)
}

/** A failed import this device may not retry can have left a half-made copy, which its owner finishes or discards on that host: no Download beside it. */
fun importLeft(job:GameJob?)=job?.kind=="import"&&job.state=="failed"&&job.may?.resume==false
/** Download asks only while no request is on its way and the copy has no listed job (no second install); a finished uninstall, or a stopped job this device may not retry, does not count. */
fun canAskDownload(installing:Boolean,job:GameJob?)=!installing&&(job==null||job.isFinished()&&(job.kind=="uninstall"||job.may?.resume==false&&!importLeft(job)))

/**
 * The Install button's busy state: busy from the press until the started job fails or leaves the
 * host's list (cancelled); a second press while busy is not sent.
 */
class InstallTracker {
 var installing by mutableStateOf(false);private set
 private var seen=false
 /** False while one is already on its way. */
 fun start():Boolean{if(installing)return false;installing=true;return true}
 fun failed(){installing=false}
 /** The host's missing-launcher question for this install; answering installs again with the answer. */
 var launcher by mutableStateOf<LauncherNeeded?>(null);private set
 fun asked(question:LauncherNeeded?){installing=false;launcher=question}
 /** The state of the game's job on its host, null when it has none. */
 fun job(state:String?){
  if(state!=null&&state!="failed")seen=true
  else if(state!=null||seen){installing=false;seen=false}
 }
}
