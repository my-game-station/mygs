package app.mygs.core.library

import org.junit.Assert.*
import org.junit.Test

class GamePageTest {
 private fun game(installed:Boolean=true,ready:Boolean=installed,running:Boolean=false,sourceId:String="s1")=
  Game("h","1".repeat(64),"Hades","name:hades",installed,ready,running,"steam",false,sourceId)

 @Test fun the_main_action_is_resume_play_install_or_back() {
  assertEquals(MainAction.RESUME,mainAction(game(running=true),online=false))
  assertEquals(MainAction.PLAY,mainAction(game(),online=true))
  assertEquals(MainAction.BACK,mainAction(game(),online=false))
  assertEquals(MainAction.INSTALL,mainAction(game(installed=false),online=true))
  assertEquals(MainAction.BACK,mainAction(game(installed=false,sourceId=""),online=true))
  assertEquals(MainAction.BACK,mainAction(game(ready=false),online=true))
 }

 @Test fun a_game_playing_on_its_host_offers_play_but_neither_resume_nor_close(){
  val local=game().copy(playedOnHost=true)
  assertEquals(MainAction.PLAY,mainAction(local,online=true))
  assertEquals(MainAction.BACK,mainAction(local,online=false))
  assertFalse(canCloseGame(local))
  assertTrue(canCloseGame(game(running=true)))
  assertEquals("Playing on Box",titleLine(local,"Box",true))
  assertEquals("Playing",variantStatus(local,null,true))
  assertEquals("Play here",playWord(local))
  assertEquals("Play here",playWord(local.copy(storeUpdate=true)))
 }

 @Test fun an_install_gives_the_button_back_when_its_job_fails_or_leaves() {
  val t=InstallTracker()
  assertTrue(t.start());assertFalse("a second press is not sent",t.start())
  t.job(null);assertTrue("no job yet",t.installing)
  t.job("running");t.job(null)
  assertFalse("the job left the host's list",t.installing)
  assertTrue(t.start());t.job("failed");assertFalse(t.installing)
 }

 private fun job(state:String,kind:String="download")=GameJob(kind,"steam","s1",state,"","","",0.4f,1.0,1,"j1","downloads")

 @Test fun the_page_replaces_download_with_the_jobs_toggle_and_cancel() {
  fun at(state:String,kind:String="download",installed:Boolean=false)=pageJobActions(job(state,kind),installed)
  for(s in listOf("queued","running","waiting_retry"))assertEquals(s,JobActions("Pause",true),at(s))
  assertEquals(JobActions("Resume",true),at("paused_by_user"))
  assertEquals(JobActions("Retry",true),at("needs_owner"))
  assertEquals(JobActions("Retry",false),at("failed"))
  assertEquals(JobActions("Retry",false),at("cancelled"))
  assertEquals(JobActions(null,true),at("paused_while_playing"))
  assertEquals("an extension install has no toggle",JobActions(null,true),at("running","extension-install"))
  assertEquals("an installed copy keeps Play and gets only the toggle",JobActions("Pause",false),at("running","update",installed=true))
 }

 @Test fun download_asks_only_without_a_request_on_its_way_or_a_listed_job() {
  assertTrue(canAskDownload(false,null))
  assertFalse(canAskDownload(true,null))
  assertFalse("a job listed after leaving and coming back",canAskDownload(false,job("running")))
  assertFalse(canAskDownload(false,job("failed")))
  assertEquals("Downloading on Box",installNote(true,"Box"))
  assertEquals("The host could not start the download",installNote(false,null))
  assertEquals("Installing from other devices is off on Box.",installNote(false,"Box",code="remote-install-off"))
  assertEquals("Installing from other devices is off on this device.",installNote(false,null,code="remote-install-off"))
  assertEquals("the phone keeps its Install wording","Installing on Box",installNote(true,"Box",install=true))
 }

 @Test fun the_page_shows_only_a_job_downloads_lists() {
  assertEquals("j1",pageJob(job("running"))?.id)
  assertEquals(null,pageJob(job("running").copy(category="game")))
  assertEquals(null,pageJob(job("running").copy(id="")))
  val ext=job("running","extension")
  assertEquals("a resumable extension job pauses",JobActions("Pause",true),pageJobActions(ext.copy(extension=TvJobExtension("i","l","g",resumable=true)),false))
  assertEquals("any other extension job only cancels",JobActions(null,true),pageJobActions(ext,false))
 }

 @Test fun the_title_line_says_where_the_copy_is() {
  assertEquals("Playing on Box",titleLine(game(running=true),"Box",true))
  assertEquals("Box is offline",titleLine(game(),"Box",false))
  assertNull(titleLine(game(),"Box",true))
  assertEquals("Installed on a host",titleLine(game(ready=false),null,true))
  assertEquals("Not installed",titleLine(game(installed=false),"Box",true))
 }
 @Test fun the_shelf_joins_the_facts_and_the_play_record_on_one_line() {
  val g=game().copy(facts=GameFacts(year="2020",genres=listOf("Action")),playSecs=7500,playStatus="beaten")
  assertEquals("2020  ·  Action  ·  Play time 2 h 5 min  ·  Beaten",factsRow(g))
  assertEquals("2020  ·  Action",factsRow(g.copy(playSecs=0,playStatus="")))
  assertEquals("Play time 3 h",factsRow(game().copy(playSecs=3*3600)))
  assertEquals("",factsRow(game()))
  assertFalse("one line",'\n' in factsRow(g))
 }
 @Test fun the_play_line_says_play_time_and_status() {
  assertEquals("Play time 2 h 5 min  ·  Beaten",playLine(game().copy(playSecs=7500,playStatus="beaten")))
  assertEquals("Play time 45 min",playLine(game().copy(playSecs=45*60+10)))
  assertEquals("Play time under a minute",playLine(game().copy(playSecs=30)))
  assertEquals("Play time 3 h",playLine(game().copy(playSecs=3*3600)))
  assertEquals("Backlog",playLine(game().copy(playStatus="backlog")))
  assertNull(playLine(game()))
  assertNull("an unknown status is not shown",playLine(game().copy(playStatus="wishlist")))
 }
 @Test fun a_missing_input_reads_needs_and_a_build_not_built() {
  val port=game(installed=false).copy(extension="port")
  assertEquals("Needs your game dump",variantStatus(port.copy(installState="needs_input",needs="your game dump"),null,true))
  assertEquals("Not built",variantStatus(port.copy(installState="not_built"),null,true))
  assertEquals("Update available",variantStatus(game().copy(updateAvailable="2"),null,true))
  assertEquals("Not installed",variantStatus(port,null,true))
  assertEquals(MainAction.BACK,mainAction(port.copy(installState="needs_input",needs="your game dump"),online=true))
  assertEquals("Needs your game dump",titleLine(port.copy(installState="needs_input",needs="your game dump"),"Box",true))
  // Its files are chosen and only its setup is left: the host does that, there is nothing to download.
  val unbuilt=port.copy(installState="not_built")
  assertEquals(MainAction.BACK,mainAction(unbuilt,online=true))
  assertEquals("Needs setup on Box",titleLine(unbuilt,"Box",true))
  assertEquals("Needs setup on a host",titleLine(unbuilt,null,true))
  val parsed=parseLibrary("h","""{"games":[{"id":"${"1".repeat(64)}","name":"Port","install_state":"needs_input","needs":"your game dump","update_available":"2"}]}""").first.single()
  assertEquals(Triple("needs_input","your game dump","2"),Triple(parsed.installState,parsed.needs,parsed.updateAvailable))
  assertFalse("an extension's newer version is no store update",parsed.storeUpdate)
 }

 @Test fun a_store_update_reads_update_and_play_and_update_available() {
  val parsed=parseLibrary("h","""{"games":[{"id":"${"1".repeat(64)}","name":"Portal 2","installed":true,"launch_ready":true,"store_update":true}]}""").first.single()
  assertTrue(parsed.storeUpdate)
  assertEquals("Update and play",playWord(parsed))
  assertEquals("Update available",titleLine(parsed,"Box",true))
  assertEquals("Update available",variantStatus(parsed,null,true))
  assertEquals("Play",playWord(game()))
  assertNull(titleLine(game(),"Box",true))
  assertEquals("Play",playWord(parsed.copy(running=true)))
 }
}
