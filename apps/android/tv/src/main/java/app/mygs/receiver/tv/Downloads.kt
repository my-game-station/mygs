package app.mygs.receiver.tv

import app.mygs.core.library.*

/** One button of a card: the feature route action, its word and icon. */
data class CardButton(val action: String, val label: String, val glyph: Glyph)

/** The desktop row's buttons that the paired route supports: the toggle (Pause, Resume or Retry), then Cancel. */
internal fun cardButtons(job: GameJob, online: Boolean): List<CardButton> {
    if (!online || job.id.isEmpty()) return emptyList()
    return jobActions(job).map { action ->
        when (action) {
            "pause" -> CardButton(action, "Pause", Glyph.PAUSE)
            "resume" -> (coverJobActions(job).toggle ?: "Resume").let {
                CardButton(action, it, if (it == "Resume") Glyph.PLAY else Glyph.RETRY)
            }
            else -> CardButton(action, "Cancel", Glyph.CLOSE)
        }
    }
}
