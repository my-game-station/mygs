package app.mygs.phone.game

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.mygs.core.library.Game
import app.mygs.core.library.GameJob
import app.mygs.core.library.InstallTracker
import app.mygs.core.library.MainAction
import app.mygs.core.library.canAskDownload
import app.mygs.core.library.coverStatus
import app.mygs.core.library.isFinished
import app.mygs.core.library.jobStep
import app.mygs.core.library.pageJob
import app.mygs.core.library.pageJobActions

internal fun phoneMainAction(game: Game, online: Boolean, targets: List<Game>): MainAction = when {
 game.running -> MainAction.RESUME
 game.ready && online -> MainAction.PLAY
 // A game waiting for an input or its setup is set up on its host: there is nothing to download.
 targets.isNotEmpty() && !game.needsSetup -> MainAction.INSTALL
 else -> MainAction.BACK
}

/** Resume or Retry, the main button in place of Download, while this copy's download is stopped and this device may start it again. */
internal fun stoppedWord(job: GameJob?) = pageJob(job)?.let { pageJobActions(it, installed = false).toggle }?.takeIf { it != "Pause" }

/** How far the stopped download came: "Paused · 70%". */
internal fun stoppedLine(job: GameJob) = coverStatus(job).let { s -> listOfNotNull(s.label, s.percent?.let { "$it%" }).joinToString(" · ") }

internal class DownloadPrompt(private val install: InstallTracker) {
 var open by mutableStateOf(false)
  private set
 var selected by mutableStateOf<Game?>(null)
  private set

 // A job that has not moved data yet says its plain step instead, with a spinner.
 fun buttonStep(jobs: List<GameJob?>) = jobs.firstNotNullOfOrNull { it?.jobStep() }

 fun buttonLabel(jobs: List<GameJob?>) = buttonStep(jobs)
  ?: if (install.installing || jobs.any { it?.state == "running" }) "Downloading"
  // Waiting for something else (a game to end, its owner): the button says so, Download would do nothing.
  else jobs.firstOrNull { it?.isFinished() == false }?.let { coverStatus(it).label } ?: "Download"

 fun ask(jobs: List<GameJob?>) {
  if (install.launcher == null && jobs.any { canAskDownload(install.installing, it) }) open = true
 }

 fun dismiss() { open = false }

 fun confirm(game: Game, job: GameJob?, start: (Game) -> Unit) {
  if (!open) return
  dismiss()
  if (!canAskDownload(install.installing, job)) return
  selected = game
  start(game)
 }
}

// The phone never installs on itself, so Download always asks; another host or store is picked in Variants.
internal fun downloadQuestion(host: String?) = "Download on ${host ?: "the host"}?"
