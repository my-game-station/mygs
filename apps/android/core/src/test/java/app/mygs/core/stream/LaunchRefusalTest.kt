package app.mygs.core.stream

import app.mygs.core.library.Game
import app.mygs.core.library.Title
import app.mygs.receiver.HapticActuator
import app.mygs.receiver.HapticPattern
import app.mygs.receiver.HapticRouter
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class LaunchRefusalTest {
 private object Still:HapticActuator{override val available=false;override val amplitudeControl=false;override fun play(pattern:HapticPattern){};override fun cancel(){}}
 private val game=Game("h","1".repeat(64),"Hades","name:hades",true,true,false,"steam",false)
 private val title=Title("name:hades","Hades",listOf(game))

 @Test fun aRefusedLaunchEndsWithTheHostsWordsForItsGamePage(){
  val player=StreamPlayer(HapticRouter(Still){0L})
  player.phase=Phase.Starting(title,game,"Starting")
  // The host's launch reply as the native bridge passes it on (myhost: QualityRefusal::StreamEncoderUnavailable).
  player.control(JSONObject().put("ok",false).put("mygs_action","launch")
   .put("message","The host cannot encode the selected picture mode. Choose Auto codec or lower the resolution or frame rate.")
   .put("error",JSONObject().put("code","stream_encoder_unavailable")).toString())
  val words="The host cannot encode the selected picture mode. Choose Auto codec or lower the resolution or frame rate"
  assertEquals(Phase.Ended(title,game,words,code="stream_encoder_unavailable"),player.phase)
  assertEquals(words,player.phase.endedNote("name:hades"))
  assertNull(player.phase.endedNote("name:other"))
 }

 @Test fun aLaunchRefusedDuringAConnectionTestSaysSoInWords(){
  val player=StreamPlayer(HapticRouter(Still){0L})
  player.phase=Phase.Starting(title,game,"Starting")
  player.control("""{"ok":false,"mygs_action":"launch","message":"connection-test-busy"}""")
  assertEquals("The host is testing a connection. Try again soon.",player.phase.endedNote("name:hades"))
 }

 @Test fun aRefusedLaunchWithoutWordsStillSaysItCouldNotStart(){
  val player=StreamPlayer(HapticRouter(Still){0L})
  player.phase=Phase.Starting(title,game,"Starting")
  player.control("""{"ok":false,"mygs_action":"launch"}""")
  assertEquals("The game could not start",player.phase.endedNote("name:hades"))
 }

 private fun refused(reply:String):String?{
  val player=StreamPlayer(HapticRouter(Still){0L})
  player.phase=Phase.Starting(title,game,"Starting")
  player.control(reply)
  return player.phase.endedNote("name:hades")
 }

 private fun typedRefusal(code:String,message:String)=refused(JSONObject().put("ok",false).put("mygs_action","launch")
  .put("message",message).put("error",JSONObject().put("code",code)).toString())

 @Test fun anUpdateRequiredRefusalTellsThePlayerToUpdateOnTheHost(){
  assertEquals("Update this game on the host first.",typedRefusal("update-required","This game could not start on the host."))
  assertEquals("Still updating. Play again when it finishes.",typedRefusal("update-still-running","This game could not start on the host."))
 }

 @Test fun aSignInRequiredRefusalUsesTheCodeRegardlessOfTheHostMessage(){
  assertEquals("Sign in to this game's store on the host first.",typedRefusal("signin-required","Host words that may change"))
 }

 @Test fun anUnknownRefusalCodeShowsTheHostsWords(){
  assertEquals("Try starting the game from the host",typedRefusal("unknown-launch-refusal","Try starting the game from the host."))
 }

 private val versionLine="MyGS cannot check Cloud with this Steam client version. Start the game on the host."
 private val unavailable="Cloud sync is unavailable. Try again, or start the game on the host."
 private val conflict="Cloud and the host have different progress. Resolve it on the host."

 @Test fun aCloudRefusalFromAnOlderHostIsWordedFromItsMarkerAndNeverShownRaw(){
  // The reply of 28 November 2026 as the TV showed it.
  val raw="cloud-action-required:{\"actions\":[\"cloud-retry\",\"cloud-local\"],\"code\":\"official_client_version_unsupported\",\"state\":\"unavailable\"}"
  assertEquals(versionLine,refused(JSONObject().put("ok",false).put("mygs_action","launch").put("message",raw).toString()))
  val setup="cloud-action-required:{\"actions\":[\"cloud-retry\",\"cloud-local\"],\"code\":\"cloud_setup_unavailable\",\"stage\":\"startup_baseline\",\"state\":\"unavailable\"}"
  assertEquals(unavailable,hostWords(setup))
  assertEquals(conflict,hostWords("cloud-action-required:{\"state\":\"conflict\",\"actions\":[\"cloud-use-local\",\"made-up\"]}"))
  // A marker whose payload does not parse is still a Cloud line.
  assertEquals(unavailable,hostWords("cloud-action-required:{oops"))
 }

 @Test fun aTypedCloudRefusalIsWordedByItsCodeNotByTheHostsSentence(){
  fun reply(code:String,reason:String?)=JSONObject().put("ok",false).put("mygs_action","launch").put("message","Host words that may change")
   .put("error",JSONObject().put("code",code).put("category","temporary").put("reason",reason?:JSONObject.NULL).put("actions",org.json.JSONArray(listOf("made-up")))).toString()
  assertEquals(versionLine,refused(reply("cloud-unavailable","official_client_version_unsupported")))
  // An unknown reason gets the general Cloud line; with no action this app knows there is no question (LaunchQuestionTest).
  assertEquals(unavailable,refused(reply("cloud-unavailable","something_new")))
  assertEquals(unavailable,refused(reply("cloud-unavailable",null)))
  assertEquals(conflict,refused(reply("cloud-conflict",null)))
  // The generic refusal has its own receiver wording.
  assertEquals("This game could not start on the host.",refused(JSONObject().put("ok",false).put("mygs_action","launch")
   .put("message","The game could not start on the host.").put("error",JSONObject().put("code","store-failed")).toString()))
 }

 @Test fun rawJsonAndHostPathsAreNeverShown(){
  assertEquals("The game could not start",hostWords("Cloud journal unreadable: /home/player/.local/share/mygs/steam"))
  assertEquals("The game could not start",hostWords("unexpected reply {\"id\":7}"))
  // A slash inside a word is not a path.
  assertEquals("Choose 1440p/60 or lower",hostWords("Choose 1440p/60 or lower."))
 }
}
