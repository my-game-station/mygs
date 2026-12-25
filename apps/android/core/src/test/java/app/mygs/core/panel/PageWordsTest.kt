package app.mygs.core.panel

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class PageWordsTest {
    @Test
    fun scopeWordsNameTheDevice() {
        assertEquals("This TV, this game", pageScopeWord("game_on_device", "TV"))
        assertEquals("This phone, this game", pageScopeWord("game_on_device", "phone"))
        assertEquals("This phone", pageScopeWord("device", "phone"))
        assertEquals("All devices", pageScopeWord("game", "phone"))
        assertNull(pageScopeWord("machine", "phone"))
        assertNull(pageScopeWord(null, "TV"))
    }

    @Test
    fun restartWordsFollowTheSheet() {
        assertNull(pageRestartWord("live"))
        assertEquals("Applies on reconnect", pageRestartWord("reconnect"))
        assertEquals("Applies on restart", pageRestartWord("restart"))
        assertEquals("Next start", pageRestartWord("next_launch"))
        assertEquals("Next start", pageRestartWord(null))
    }
}
