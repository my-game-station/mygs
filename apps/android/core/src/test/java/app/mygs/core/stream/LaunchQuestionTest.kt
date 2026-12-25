package app.mygs.core.stream

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class LaunchQuestionTest {
 private fun ask(json:String)=launchQuestion(JSONObject(json))
 private val time={s:Long->"t$s"}
 /** A time or a size that keeps its own order inside a line of the other direction. */
 private fun own(part:String)="\u2068$part\u2069"
 private val conflict="""{"code":"cloud-conflict","category":"conflict","reason":"versions_diverged","actions":["cloud-use-remote","cloud-use-local"],
  "choice":{"local":{"saved":1700000000,"bytes":2097152,"device":"this host"},"remote":{"saved":1700000600,"bytes":1536,"device":null},"account":null},"new_key":[1]}"""

 @Test fun aConflictShowsBothSidesAndNamesTheHostOnItsButton(){
  val q=ask(conflict)!!
  assertEquals("Cloud and the host have different progress",q.title)
  assertEquals(listOf("Cloud: ${own("t1700000600")} · ${own("1.5 KB")}","GamingPc: ${own("t1700000000")} · ${own("2.0 MB")}"),q.lines("GamingPc",time))
  assertEquals(listOf("cloud-use-remote" to "Use Cloud","cloud-use-local" to "Use GamingPc"),q.choices("GamingPc").map{it.id to it.label})
  assertEquals("Use this host",q.choices("this host")[1].label)
  // Only the answers the host says keep a copy of the other side say so; an older host says nothing.
  assertEquals(listOf("",""),q.choices("Den").map{it.detail})
  val epic=ask(conflict.replace("\"new_key\"","\"backup\":[\"cloud-use-remote\",\"steam-client\"],\"new_key\""))!!
  assertEquals(listOf("The other side is backed up first",""),epic.choices("Den").map{it.detail})
 }

 @Test fun aFailedBackupSaysSoAboveTheSameQuestion(){
  val before=ask(conflict)!!
  val q=ask(conflict.replace("versions_diverged","conflict_preservation_failed"))!!
  assertEquals(listOf("The backup failed, so nothing was changed.")+before.lines("Den",time),q.lines("Den",time))
  assertEquals(before.title,q.title);assertEquals(before.choices("Den"),q.choices("Den"));assertTrue(q.opensOnCancel)
  // Steam's own backup failed: a failed sync, so the line stands alone.
  val sync=ask("""{"code":"cloud-unavailable","reason":"conflict_preservation_failed","actions":["cloud-retry","cloud-local"]}""")!!
  assertEquals("Cloud sync is unavailable",sync.title)
  assertEquals(listOf("The backup failed, so nothing was changed."),sync.lines("Den",time))
 }

 @Test fun unknownTimesAreLeftOutAndCloudSaysWhenItsCopyCameFromThisHost(){
  val q=ask("""{"code":"cloud-conflict","reason":"other_account","actions":["cloud-use-local","cloud-use-remote"],
   "choice":{"local":{"saved":null,"bytes":10},"remote":{"bytes":3145728,"device":"this host"},"account":"Steam account …1234"}}""")!!
  assertEquals("The host has progress from another account",q.title)
  assertEquals(listOf("Cloud: ${own("3.0 MB")} · from Den","Den: ${own("0.0 KB")}","Steam account …1234"),q.lines("Den",time))
  // The host's order is kept.
  assertEquals(listOf("cloud-use-local","cloud-use-remote"),q.actions)
  // A conflict without its sides still asks, with no side lines.
  assertEquals(emptyList<String>(),ask("""{"code":"cloud-conflict","actions":["cloud-use-remote"]}""")!!.lines("Den",time))
 }

 @Test fun aFailedSyncAndTheRouteQuestionHaveTheirOwnLineAndButtons(){
  val sync=ask("""{"code":"cloud-unavailable","category":"temporary","reason":null,"actions":["cloud-retry","cloud-local"]}""")!!
  assertEquals("Cloud sync is unavailable",sync.title)
  assertEquals(listOf("Retry","Play without Cloud"),sync.choices("Den").map{it.label})
  assertEquals(emptyList<String>(),sync.lines("Den",time))
  assertEquals("MyGS cannot check Cloud with this Steam client version",ask("""{"code":"cloud-unavailable","reason":"official_client_version_unsupported","actions":["cloud-local"]}""")!!.title)
  val route=ask("""{"code":"standalone-failed","category":"temporary","actions":["steam-client"]}""")!!
  assertEquals("MyGS could not start the game",route.title)
  assertEquals(listOf("steam-client" to "Play through Steam"),route.choices("Den").map{it.id to it.label})
  // The host refuses "Play with MyGS" from a paired device, so it is never offered.
  assertNull(ask("""{"code":"steam-client-failed","actions":["standalone"]}"""))
  assertEquals(listOf("steam-client"),ask("""{"code":"standalone-failed","actions":["standalone","steam-client"]}""")!!.actions)
 }

 @Test fun aQuestionWhoseFirstAnswerReplacesProgressOpensOnCancel(){
  assertTrue(ask(conflict)!!.opensOnCancel)
  fun sync(vararg actions:String)=ask("""{"code":"cloud-unavailable","actions":[${actions.joinToString{"\"$it\""}}]}""")!!.opensOnCancel
  assertTrue(sync("cloud-steam"))
  assertFalse(sync("cloud-retry","cloud-steam"));assertFalse(sync("cloud-local"))
  assertFalse(ask("""{"code":"standalone-failed","actions":["steam-client"]}""")!!.opensOnCancel)
 }

 @Test fun aSteamAppCopyAsksRetryOrUseSteamsSaves(){
  val closed=ask("""{"code":"cloud-unavailable","reason":"mygs_progress_unfinished","actions":["cloud-retry","cloud-steam"]}""")!!
  assertEquals("MyGS has unfinished Cloud progress for this game",closed.title)
  assertEquals(listOf("Retry","Use Steam's saves"),closed.choices("Den").map{it.label})
  val running=ask("""{"code":"cloud-unavailable","reason":"mygs_progress_close_steam","actions":["cloud-steam"]}""")!!
  assertEquals(listOf("cloud-steam"),running.actions)
  assertEquals("Close Steam to retry MyGS Cloud, or use Steam's saves",running.title)
  assertNull(restartAction("cloud-steam"))
 }
 @Test fun anOlderHostOrNoKnownActionAsksNothing(){
  assertNull(launchQuestion(null))
  assertNull(ask("""{"code":"cloud-conflict","category":"conflict","reason":null}"""))
  assertNull(ask("""{"code":"cloud-unavailable","actions":[]}"""))
  assertNull(ask("""{"code":"cloud-unavailable","actions":["made-up","cancel",7,null]}"""))
  assertNull(ask("""{"actions":["cloud-retry"]}"""))
  // An action of another question is not offered: a failed sync has no sides to choose, a route error no Cloud action.
  assertNull(ask("""{"code":"cloud-unavailable","actions":["cloud-use-remote","steam-client"]}"""))
  assertNull(ask("""{"code":"store-failed","actions":["cloud-local"]}"""))
  assertEquals(listOf("cloud-retry"),ask("""{"code":"cloud-unavailable","actions":["made-up","cloud-retry","cancel","cloud-retry"]}""")!!.actions)
 }

 @Test fun hostileFieldsNeverReachTheScreen(){
  val q=ask("""{"code":"cloud-conflict","reason":"/home/player/.steam {\"id\":7}","actions":["cloud-use-remote"],"message":"/home/x",
   "choice":{"local":{"saved":"yesterday","bytes":-5,"device":"/dev/sda"},"remote":{"saved":-1,"bytes":1.5,"device":{"a":1}},"account":"Steam account 76561198000000000 /home"}}""")!!
  assertEquals("",q.reason)
  assertEquals("Cloud and the host have different progress",q.title)
  assertEquals(listOf("Cloud: ${own("0.0 KB")}","Den: ${own("0.0 KB")}"),q.lines("Den",time))
  assertNull(q.account)
  val shown=(q.lines("Den",time)+q.title+q.choices("Den").flatMap{listOf(it.label,it.detail)}).joinToString("\n")
  assert('/' !in shown&&'{' !in shown&&"7656" !in shown){shown}
 }

 @Test fun aRefusalWithAQuestionEndsOnTheGamePageAndCancelKeepsItsLine(){
  val player=TestPlayer()
  player.phase=Phase.Starting(TestPlayer.TITLE,TestPlayer.GAME,"Starting")
  player.control(JSONObject().put("ok",false).put("mygs_action","launch").put("message","Host words that may change").put("error",JSONObject(conflict)).toString())
  val ended=player.phase as Phase.Ended
  assertEquals(ask(conflict),ended.question)
  assertEquals("Cloud and the host have different progress",player.phase.endedNote("name:hades"))
  player.dismissQuestion()
  assertEquals(ended.copy(question=null),player.phase)
  assertEquals(emptyList<String>(),player.types)
 }

 @Test fun anAnswerLaunchesTheSameGameWithItsActionAndARestartDoesNotRepeatACloudAnswer(){
  val player=TestPlayer()
  val id=ask(conflict)!!.choices("Den")[0].id
  // What TvApp.play and PhoneApp.play start with for a chosen action.
  player.startRequest(TestPlayer.GAME.copy(running=false),JSONObject(TestPlayer.DISPLAY),StreamSetup.launchOptions(id))
  val sent=player.sent.single()
  assertEquals("launch",sent.getString("type"));assertEquals(TestPlayer.GAME.id,sent.getString("game"));assertEquals("cloud-use-remote",sent.getString("launch_action"))
  // An older host otherwise falls back to its memory copy; a current one ignores the value.
  assertEquals("auto",sent.getString("capture"))
  assertNull(restartAction("cloud-use-remote"));assertNull(restartAction("cloud-local"));assertNull(restartAction(null))
  // A route answer is for that launch only, as on the desktop.
  assertNull(restartAction("steam-client"));assertNull(restartAction("standalone"));assertNull(restartAction("standalone-cloud-local"))
  assertEquals("epic-play-offline",restartAction("epic-play-offline"))
 }
}
