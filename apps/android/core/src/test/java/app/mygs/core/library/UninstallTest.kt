package app.mygs.core.library

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class UninstallTest {
 private val copy=Game("h","a".repeat(64),"Game","game",true,true,false,"steam",false,"620",store="steam",installCapabilities=listOf("install","uninstall"))
 private val job=GameJob("install","steam","steam:620","running","","","",null,0.0,0,id="j")

 @Test fun offeredOnlyForAnInstalledIdleCopyTheHostCanUninstall(){
  assertTrue(canUninstall(copy,null,online=true))
  assertFalse(canUninstall(copy,null,online=false))
  assertFalse(canUninstall(copy.copy(installed=false),null,online=true))
  assertFalse(canUninstall(copy.copy(installCapabilities=listOf("install")),null,online=true))
  assertFalse(canUninstall(copy.copy(running=true),null,online=true))
  assertFalse(canUninstall(copy.copy(playedOnHost=true),null,online=true))
  assertFalse(canUninstall(copy,job,online=true))
  assertTrue(canUninstall(copy,job.copy(state="failed"),online=true))
 }

 @Test fun theRequestNamesTheStoreAndSourceId(){
  val (path,body)=uninstallRequest(copy)
  assertEquals("/mygs/v1/jobs/uninstall",path)
  assertEquals("steam",body.getString("store"))
  assertEquals("620",body.getString("id"))
  assertEquals(setOf("store","id"),body.keys().asSequence().toSet())
  // A host from before the store field still gets the source name.
  assertEquals("steam",uninstallRequest(copy.copy(store=null)).second.getString("store"))
 }

 private fun uninstallJob(state:String,code:String?=null)=GameJob("uninstall","steam","steam:620",state,"Steam said no: /home/x","","",null,0.0,0,id="u",category="downloads",lastErrorCode=code)

 @Test fun anUninstallJobNeverOffersRetry(){
  for(state in listOf("failed","cancelled","needs_owner"))assertEquals(null,coverJobActions(uninstallJob(state)).toggle)
  assertEquals(listOf("cancel"),jobActions(uninstallJob("running")))
  assertEquals(emptyList<String>(),jobActions(uninstallJob("failed")))
  // A finished uninstall takes no page button, so the game keeps Download or Play.
  assertEquals(null,pageJob(uninstallJob("failed")))
  assertTrue(canAskDownload(false,uninstallJob("failed","not-installed")))
  assertFalse(canAskDownload(false,uninstallJob("running")))
 }

 @Test fun aFailedUninstallSaysWhyFromItsCodeNeverTheMessage(){
  assertEquals("Close the game first",uninstallFailure(uninstallJob("failed","game-running")))
  assertEquals("Close the game first",uninstallFailure(uninstallJob("failed","busy")))
  // Already gone is not a failure line; its refusal and notice say "Already uninstalled".
  assertEquals(null,uninstallFailure(uninstallJob("failed","not-installed")))
  assertEquals("Already uninstalled",uninstallFailureText("not-installed","steam"))
  assertEquals("Removing from other devices is off on this device.",uninstallFailureText("remote-uninstall-off","steam"))
  assertEquals("Uninstall it in Steam",uninstallFailure(uninstallJob("failed","uninstall-by-client")))
  assertEquals("Steam is needed to uninstall this",uninstallFailure(uninstallJob("failed","client-required")))
  assertEquals("Steam closed, try again",uninstallFailure(uninstallJob("failed","conflict")))
  assertEquals("Open Steam to remove it",uninstallFailure(uninstallJob("failed","installation-changed")))
  assertEquals("Couldn't uninstall",uninstallFailure(uninstallJob("failed","whatever")))
  assertEquals("Couldn't uninstall",uninstallFailure(uninstallJob("needs_owner")))
  assertEquals(null,uninstallFailure(uninstallJob("running")))
  assertEquals(null,uninstallFailure(uninstallJob("failed").copy(kind="download")))
 }

 @Test fun anUninstallInProgressSaysUninstallingWithTheSpinner(){
  val s=coverStatus(uninstallJob("running"))
  assertEquals("Uninstalling",s.label)
  assertTrue(s.busy)
  assertTrue(uninstalling(copy,null,asked=true))
  assertFalse(uninstalling(copy.copy(installed=false),null,asked=true))
  assertTrue(uninstalling(copy,uninstallJob("queued"),asked=false))
  assertFalse(uninstalling(copy,uninstallJob("completed"),asked=false))
 }

 @Test fun alreadyUninstalledIsNotAFailure(){
  val gone=uninstallJob("failed","not-installed")
  assertEquals(null,uninstallFailure(gone))
  assertEquals(null,jobFor(copy,listOf(gone)))
  assertEquals("Portal: Already uninstalled",finishNotice(gone.copy(title="Portal")))
  assertEquals("Couldn't uninstall Portal: Uninstall it in Steam",finishNotice(uninstallJob("failed","uninstall-by-client").copy(title="Portal")))
  assertEquals("Couldn't uninstall Portal",finishNotice(uninstallJob("failed","odd").copy(title="Portal")))
 }
}
