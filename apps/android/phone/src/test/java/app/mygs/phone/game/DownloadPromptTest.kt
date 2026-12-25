package app.mygs.phone.game

import app.mygs.core.library.JobMay
import app.mygs.core.library.Game
import app.mygs.core.library.GameJob
import app.mygs.core.library.InstallTracker
import app.mygs.core.library.MainAction
import app.mygs.core.library.buildTitles
import app.mygs.core.library.downloadTargets
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class DownloadPromptTest {
 private val install = InstallTracker()
 private val prompt = DownloadPrompt(install)
 private val running = GameJob("download", "steam", "42", "running", "", "", "", null, 0.0, 0)
 private val steam = Game("den", "a", "Game", "game", false, false, false, "steam", false,
  sourceId = "42", store = "steam", installCapabilities = listOf("install"))
 private val epic = steam.copy(hostId = "office", id = "b", source = "epicgames", store = "epic")
 private val hostNames = mapOf("den" to "Den", "office" to "Office")

 @Test fun the_button_says_download_or_downloading() {
  assertEquals("Download", prompt.buttonLabel(listOf(null)))
  assertEquals("Downloading", prompt.buttonLabel(listOf(null, running)))
  install.start()
  assertEquals("Downloading", prompt.buttonLabel(listOf(null)))
 }

 @Test fun a_job_that_has_not_moved_shows_its_step() {
  val signing = running.copy(step = "Signing in to Steam")
  assertEquals("Signing in to Steam", prompt.buttonLabel(listOf(null, signing)))
  assertEquals("Signing in to Steam", prompt.buttonStep(listOf(signing)))
  assertEquals(null, prompt.buttonStep(listOf(signing.copy(state = "paused_by_user"))))
  assertEquals("Downloading", prompt.buttonLabel(listOf(running)))
 }

 @Test fun download_asks_on_the_shown_copys_host_before_starting() {
  assertEquals("Download on Office?", downloadQuestion(hostNames["office"]))
  assertEquals("Download on the host?", downloadQuestion(null))
  prompt.ask(listOf(null))
  assertTrue(prompt.open)
  assertFalse(install.installing)
  prompt.confirm(epic, null) {
   assertEquals(epic, it)
   assertTrue(install.start())
  }
  assertFalse(prompt.open)
  assertTrue(install.installing)
  assertEquals(epic, prompt.selected)
 }

 @Test fun a_game_waiting_for_its_input_or_setup_has_no_download() {
  for (state in listOf("needs_input", "not_built")) {
   val waiting = epic.copy(installState = state)
   val targets = downloadTargets(null, listOf(waiting)) { true }.targets
   assertEquals(listOf(waiting), targets)
   assertEquals(state, MainAction.BACK, phoneMainAction(waiting, true, targets))
  }
 }

 @Test fun only_the_shown_copy_can_download() {
  val local = steam.copy(store = null, installCapabilities = emptyList())
  val title = buildTitles(listOf(local, epic)).single()
  assertEquals(2, title.copies.size)
  val targets = downloadTargets(null, listOf(local)) { true }.targets
  assertEquals(MainAction.BACK, phoneMainAction(local, true, targets))
  assertEquals(MainAction.INSTALL, phoneMainAction(epic, true, downloadTargets(null, listOf(epic)) { true }.targets))
  assertEquals(MainAction.PLAY, phoneMainAction(local.copy(installed = true, ready = true), true, targets))
  prompt.ask(emptyList())
  assertFalse(prompt.open)
 }

 @Test fun not_now_closes_the_sheet_without_starting() {
  prompt.ask(listOf(null))
  prompt.dismiss()
  assertFalse(prompt.open)
  prompt.confirm(epic, null) { error("A dismissed prompt must not start a download") }
  assertFalse(install.installing)
 }

 @Test fun a_pending_request_or_existing_job_blocks_another_prompt_for_the_copy() {
  install.start()
  prompt.ask(listOf(null))
  assertFalse(prompt.open)
  install.failed()

  for (job in listOf(running, running.copy(state = "failed"))) {
   prompt.ask(listOf(job))
   assertFalse(prompt.open)
  }
  prompt.ask(listOf(running, null))
  assertTrue(prompt.open)
 }

 @Test fun a_job_that_appears_while_asking_blocks_confirmation() {
  prompt.ask(listOf(null))
  prompt.confirm(steam, running) { error("The host already has a download job") }
  assertFalse(prompt.open)
  assertFalse(install.installing)
 }

 @Test fun a_stopped_download_goes_on_from_the_page() {
  val stopped = running.copy(id = "j", category = "downloads", status = "Paused", fraction = 0.7f, state = "paused_by_user")
  assertEquals("Resume", stoppedWord(stopped))
  assertEquals("Paused · 70%", stoppedLine(stopped))
  assertEquals("Retry", stoppedWord(stopped.copy(state = "failed")))
  // Not this device's to start again, still running, or nothing there: no such button.
  for (job in listOf(stopped.copy(may = JobMay(resume = false, pause = false)), stopped.copy(state = "running"), null)) assertEquals(null, stoppedWord(job))
  // One that waits for something else says what, in place of a Download that does nothing.
  assertEquals("Paused while playing", prompt.buttonLabel(listOf(stopped.copy(state = "paused_while_playing", status = "Paused while playing"))))
  assertEquals("Download", prompt.buttonLabel(listOf(stopped.copy(state = "cancelled"))))
 }
}
