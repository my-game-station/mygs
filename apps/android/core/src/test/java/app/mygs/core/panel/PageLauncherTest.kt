package app.mygs.core.panel

import app.mygs.core.emulator.ExtensionEntry
import app.mygs.core.emulator.ExtensionPane
import app.mygs.core.library.Game
import app.mygs.core.library.Title
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class PageLauncherTest {
    private val launcher = "b".repeat(64)
    private val body = """{"revision":"p","launcher_game":"$launcher","sections":[
        {"id":"connect","surface":"panel","revision":"r","items":[
            {"id":"open","kind":"button","label":"Open Ubisoft Connect","remote":true,"launch":true},
            {"id":"repair","kind":"button","label":"Repair","remote":true},
            {"id":"tray","kind":"switch","label":"Tray","scope":"device","value":true}
        ]}
    ]}"""

    @Test
    fun aPageCarriesItsLauncherGameAndLaunchButton() {
        val page = parsePage(body)
        assertEquals(launcher, page.launcherGame)
        assertTrue(page.sections.single().items.first().raw.optBoolean("launch"))
        assertNull(parsePage("""{"revision":"p","sections":[]}""").launcherGame)
    }

    @Test
    fun pressingAnExtensionLaunchButtonLaunchesWithoutARoute() {
        val target = PageTarget.extension("den", "store")
        val requests = mutableListOf<String>()
        val launches = mutableListOf<String>()
        val data = GamePanelData({ _, method, path, _, _ ->
            requests += "$method $path"
            PanelReply(200, body)
        }, { it() }, { it() }, {}, {})
        data.load(target, online = true)
        data.press(target, "connect", "open") { launches += it }
        data.press(target, "connect", "repair") { launches += it }
        assertEquals(listOf("open"), launches)
        assertEquals(listOf("GET /mygs/v1/extensions/store/page"), requests)
    }

    @Test
    fun theExtensionPanelKeepsOnlyLaunchButtonsAndStartsTheLauncherOnItsHost() {
        val pane = ExtensionPane({ _, _, _, _, _ -> PanelReply(200, body) }, { it() }, { it() }, {}, { _, _ -> })
        pane.show("den", ExtensionEntry("store", "Store", "1.0", "Ready")) {}
        val section = pane.panelSections().single()
        assertEquals(listOf("open", "tray"), section.items.map { it.id })
        val plays = mutableListOf<Triple<Title, Game, String>>()
        pane.press(section, section.items.first()) { title, game, action -> plays += Triple(title, game, action) }
        val (title, game, action) = plays.single()
        assertEquals("open", action)
        assertEquals("den", game.hostId)
        assertEquals(launcher, game.id)
        assertEquals("Store", title.name)
        assertEquals(listOf(game), title.copies)
    }
}
