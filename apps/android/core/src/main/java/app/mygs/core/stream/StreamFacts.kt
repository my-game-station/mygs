package app.mygs.core.stream

import app.mygs.core.library.*
import app.mygs.core.library.LauncherNeeded as MygsLauncherNeeded

/** Plain words for typed host refusals and markers from older hosts. */
fun hostWords(text:String,host:String="The host",error:org.json.JSONObject?=null):String{
 // Older hosts can put a protocol marker where newer hosts put a typed code.
 val code=error?.optString("code")?.takeIf{it.isNotEmpty()}
  ?:LEGACY_CAPTURE_REFUSAL.find(text)?.groupValues?.get(1)
  ?:text.takeIf{it=="host-busy"}
 when(code){
  "installation-not-ready","not-installed"->return "Finish installing this game on the host first."
  "store-failed","native-capture-unavailable","capture-action-required"->return "This game could not start on the host."
  "update-required"->return "Update this game on the host first."
  "update-still-running"->return "Still updating. Play again when it finishes."
  "signin-required"->return "Sign in to this game's store on the host first."
  "connection-required","reconnecting","rate-limited"->return "The store could not be reached. Try again soon."
  "keyring-locked"->return "Unlock the keyring on the host first."
  "environment-required"->return "This game's setup needs attention on the host."
  "runtime-required"->return "A runtime this game needs is not set up on the host."
  "close-required"->return "Close the store's own app on the host first."
  "game-requirement"->return "This game cannot start this way."
  "backup-space"->return "There is no room on the host for the save backup."
  "busy"->return "The host is busy with this game. Try again soon."
  // A different game holds the host; a host before typed refusals sends the bare code.
  "host-busy"->return "$host is busy. Try again soon."
  // Play here for a game on the host's own screen did not reach this device.
  "takeover-failed"->return "The game could not move here. It keeps playing on $host."
  "streamscope-repair"->return "$host needs MyGS reinstalled to repair Streamscope."
  "game-window-never-shown"->return "The game window did not open."
  "game-first-frame-missing"->return "The game window opened but showed no picture."
  "game-not-started"->return "The game did not start."
 }
 if(code=="cloud-conflict"||code=="cloud-unavailable")return cloudWords(code=="cloud-conflict",error?.optString("reason"))
 // A host before typed refusals sends the marker and its JSON as the message.
 if(CLOUD_MARK in text){
  val facts=runCatching{org.json.JSONObject(text.substringAfter(CLOUD_MARK).lineSequence().first())}.getOrNull()
  return cloudWords(facts?.optString("state")=="conflict",facts?.optString("code"))
 }
 return if("connection-test-busy" in text)"$host is testing a connection. Try again soon."
  // Raw JSON or a host path is never shown.
  else if('{' in text||Regex("""(^|\s)/\w""").containsMatchIn(text))"The game could not start"
  else text.substringBefore(". Reconnect").trim().removeSuffix(".")
}
private val LEGACY_CAPTURE_REFUSAL=Regex("""(?:^|: )(native-capture-unavailable|capture-action-required)(?=:|$)""")
private const val CLOUD_MARK="cloud-action-required:"
/** A Cloud refusal in one line, from a host that sends no question ([launchQuestion]): Play is the retry. */
private fun cloudWords(conflict:Boolean,reason:String?)=if(conflict)"Cloud and the host have different progress. Resolve it on the host."
 else if(reason=="official_client_version_unsupported")"MyGS cannot check Cloud with this Steam client version. Start the game on the host."
 else "Cloud sync is unavailable. Try again, or start the game on the host."

/** What the stream negotiated, for the performance bar. */
data class StreamFacts(val codec:String,val width:Int,val height:Int,val fps:Int,val hdr:Boolean,val bitrateKbps:Int?,
 /** The exact rate x1000 the host streams at (59940 on a 59.94 Hz screen); it counts only while it rounds up to [fps]. */
 val fpsMillis:Int?=null)

internal const val GAME_WAITING="game-waiting"
internal const val GAME_ON_OTHER_SCREEN="game-on-other-screen"

/**
 * `Action::Watch`: the stream's own capabilities from [playingDisplay], no input on this connection until the host
 * says it leads. [join] names the game and lead this device chose Join for (a host listing `join-v1`).
 */
fun watchRequest(playingDisplay:org.json.JSONObject?,join:org.json.JSONObject?=null)=org.json.JSONObject().put("type","watch").put("playing_display",playingDisplay).apply{if(join!=null)put("join",join)}

sealed interface Phase {
 data object Idle:Phase
 /** Asked the host to start or resume; [stage] is the host's last word, [steps] the launch's bar while the host prepares the game. */
 data class Starting(val title:Title,val game:Game,val stage:String,val steps:LaunchSteps?=null):Phase
 data class Asking(val title:Title,val game:Game,val code:String,val runningGame:String,val device:String,val gameId:String,val deviceId:String,val viewers:Boolean=false,val fps:Int?=null,val joinable:Boolean=false):Phase {
  val question get()=if(code==GAME_WAITING)"$runningGame is still running. Close it and start ${game.name}?"
   else "$runningGame is playing on $device. Play it here?"
  val confirmLabel get()=if(code==GAME_WAITING)"Close and start" else "Play here"
  /** The host would admit this device beside the other device's screen now (`watchable`; viewers-v1). */
  val canWatch get()=viewers&&code==GAME_ON_OTHER_SCREEN
  /** Join on a host listing it (`joinable`, join-v1), else Watch. */
  val watchLabel get()=if(joinable)"Join" else "Watch"
  /** The game and lead this device saw, which Join names; null from a host without Join. */
  val joinTarget get()=if(joinable&&gameId.isNotEmpty()&&deviceId.isNotEmpty())org.json.JSONObject().put("game",gameId).put("device",deviceId) else null
  /** The other game waits out its grace period here: starting this one closes it. */
  val waiting get()=code==GAME_WAITING
 }
 /** The host asks for a missing launcher extension before this launch. */
 data class LauncherNeeded(val title:Title,val game:Game,val launcher:MygsLauncherNeeded):Phase
 data class Playing(val title:Title,val game:Game):Phase
 /** The stream ended or could not start. A hand-over returns to the library. */
 /** [question] is what the host asked when it refused the launch ([launchQuestion]); the game page shows it until it is answered or closed. */
 /** [tone] colours [message]: a normal end is neutral, only a problem is warn or error. */
 data class Ended(val title:Title,val game:Game,val message:String?,val continued:Boolean=false,val question:LaunchQuestion?=null,val tone:EndTone=EndTone.ERROR,
  /** The typed code of the refusal that ended it, when the host sent one. */
  val code:String?=null):Phase
}
/** A launch action that answers one refusal (a Cloud or route answer): Restart game must not send it again. */
fun restartAction(action:String?)=action?.takeUnless{it.startsWith("cloud-")||it=="steam-client"||it.startsWith("standalone")}
/** Why the stream of the title [key] ended, for its game page; null for another title or a quiet end. */
fun Phase.endedNote(key:String)=(this as? Phase.Ended)?.takeIf{it.title.key==key}?.message
/** The tone of [endedNote]: neutral when there is no note. */
fun Phase.endedTone(key:String)=(this as? Phase.Ended)?.takeIf{it.title.key==key&&it.message!=null}?.tone?:EndTone.NEUTRAL
