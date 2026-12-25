package app.mygs.receiver.tv

import app.mygs.core.library.GameJob
import org.junit.Assert.assertEquals
import org.junit.Test

class DownloadsTest {
    private val base = GameJob("download", "steam", "g1", "running", "", "", "", 0.5f, 100.0, 1, id = "a", category = "downloads", title = "Game")

    @Test
    fun buttonsPerState() {
        fun labels(job: GameJob, online: Boolean = true) = cardButtons(job, online).map { "${it.action}:${it.label}:${it.glyph}" }
        assertEquals(listOf("pause:Pause:PAUSE", "cancel:Cancel:CLOSE"), labels(base))
        assertEquals(listOf("pause:Pause:PAUSE", "cancel:Cancel:CLOSE"), labels(base.copy(state = "queued")))
        assertEquals(listOf("resume:Resume:PLAY", "cancel:Cancel:CLOSE"), labels(base.copy(state = "paused_by_user")))
        assertEquals(listOf("resume:Retry:RETRY", "cancel:Cancel:CLOSE"), labels(base.copy(state = "needs_owner")))
        assertEquals(listOf("cancel:Cancel:CLOSE"), labels(base.copy(state = "paused_while_playing")))
        assertEquals(listOf("resume:Retry:RETRY"), labels(base.copy(state = "failed")))
        assertEquals(listOf("resume:Retry:RETRY"), labels(base.copy(state = "cancelled")))
        assertEquals(emptyList<String>(), labels(base.copy(state = "completed")))
        assertEquals(listOf("cancel:Cancel:CLOSE"), labels(base.copy(kind = "extension-install")))
        // An offline host takes no action.
        assertEquals(emptyList<String>(), labels(base, online = false))
    }
}
