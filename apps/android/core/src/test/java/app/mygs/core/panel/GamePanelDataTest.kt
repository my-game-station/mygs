package app.mygs.core.panel

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import app.mygs.core.library.Game

class GamePanelDataTest {
    @Test
    fun resetTakesOnlyThisDevicesOwnGameValues() {
        val page = parsePage("""{"revision":"p","sections":[{"id":"s","surface":"panel","tab":"source","revision":"r","items":[
            {"id":"a","kind":"switch","label":"A","scope":"game_on_device","value":true,"from":"game_on_device"},
            {"id":"b","kind":"switch","label":"B","scope":"game_on_device","value":true,"from":"default"},
            {"id":"c","kind":"switch","label":"C","scope":"device","value":true,"from":"device"},
            {"id":"d","kind":"switch","label":"D","scope":"game_on_device","value":true,"from":"game_on_device","disabled_reason":"Locked"},
            {"id":"e","kind":"choice","label":"E","scope":"game_on_device","value":"x","from":"game_on_device","no_reset":true}]}]}""")
        val section = page.sectionsFor("panel").single()
        assertEquals(listOf("s" to "a"), resetItems(listOf(section)))
        val inherited = section.copy(items = section.items.filter { it.from == "default" })
        assertEquals(emptyList<Pair<String, String>>(), resetItems(listOf(inherited)))
        assertEquals(emptyList<Pair<String, String>>(), resetItems(emptyList()))
    }

    @Test
    fun eachQueuedEditUsesTheRevisionReturnedByThePreviousWrite() {
        val target = PageTarget.game("den", "a".repeat(64))
        val work = ArrayDeque<() -> Unit>()
        val revisions = mutableListOf<String>()
        var revision = 1
        fun page(value: Long) = PanelReply(
            200,
            """{"revision":"p$revision","game":"${target.id}","sections":[
                {"id":"picture","surface":"panel","revision":"r$revision","items":[
                    {"id":"scale","kind":"number","label":"Scale","scope":"device","value":$value}
                ]}
            ]}""",
        )
        val data = GamePanelData({ _, method, _, body, _ ->
            if (method == "GET") page(1) else {
                revisions += body!!.getString("revision")
                revision++
                page(body.getJSONObject("values").getLong("scale"))
            }
        }, { work.addLast(it) }, { it() }, {}, {})
        data.load(target, online = false)
        assertEquals(0, work.size)
        assertNull(data.page)
        data.load(target, online = true)
        work.removeFirst()()
        data.edit(target, "picture", "scale", 2L)
        data.edit(target, "picture", "scale", 3L)
        data.edit(target, "picture", "scale", 4L)
        assertEquals(1, work.size)
        assertEquals(4L, data.pageFor(target)?.sections?.single()?.items?.single()?.value)
        work.removeFirst()()
        assertEquals(1, work.size)
        work.removeFirst()()
        assertEquals(listOf("r1", "r2"), revisions)
        assertEquals(4L, data.page?.sections?.single()?.items?.single()?.value)
    }

    @Test
    fun uninstallPostsTheCopyAndShowsTheHostsRefusal() {
        val game = Game("den", "a".repeat(64), "Game", "game", true, true, false, "steam", false, "620",
            store = "steam", installCapabilities = listOf("uninstall"))
        val target = PageTarget.game("den", game.id)
        val work = ArrayDeque<() -> Unit>()
        val posts = mutableListOf<Pair<String, String>>()
        var answer = PanelReply(409, """{"error":"uninstall-by-client","message":"Close Steam first"}""")
        var refused = 0
        var refreshed = 0
        val data = GamePanelData({ _, method, path, body, _ ->
            if (method == "GET") PanelReply(200, """{"revision":"p","game":"${game.id}","sections":[]}""")
            else { posts += path to body.toString(); answer }
        }, { work.addLast(it) }, { it() }, { refused++ }, { refreshed++ })
        data.load(target, online = true)
        work.removeFirst()()
        data.uninstall(target, game)
        work.removeFirst()()
        assertEquals(listOf("/mygs/v1/jobs/uninstall" to """{"store":"steam","id":"620"}"""), posts)
        assertEquals("Uninstall it in Steam", data.note)
        assertEquals(1, refused)
        assertEquals(1, refreshed)
        answer = PanelReply(200, """{"id":"j"}""")
        data.uninstall(target, game)
        while (work.isNotEmpty()) work.removeFirst()()
        assertNull(data.note)
        assertEquals(1, refused)
        assertEquals(2, refreshed)
        // Already gone reads plainly and is not an error.
        answer = PanelReply(409, """{"error":"not-installed","message":"x"}""")
        var sent: Boolean? = null
        data.uninstall(target, game) { sent = it }
        work.removeFirst()()
        assertEquals("Already uninstalled", data.note)
        assertEquals(1, refused)
        assertEquals(false, sent)
        // Another copy's page takes no uninstall.
        data.uninstall(PageTarget.game("other", game.id), game)
        assertEquals(0, work.size)
    }

    @Test
    fun anUninstallDroppedByAPageChangeSaysItWasNotSent() {
        val game = Game("den", "a".repeat(64), "Game", "game", true, true, false, "steam", false, "620",
            store = "steam", installCapabilities = listOf("uninstall"))
        val target = PageTarget.game("den", game.id)
        val work = ArrayDeque<() -> Unit>()
        val data = GamePanelData({ _, method, _, _, _ ->
            if (method == "GET") PanelReply(200, """{"revision":"p","game":"${game.id}","sections":[]}""") else PanelReply(200, """{"id":"j"}""")
        }, { work.addLast(it) }, { it() }, {}, {})
        data.load(target, online = true)
        var sent: Boolean? = null
        // Queued behind the page load, then the panel moves to another copy before it is sent.
        data.uninstall(target, game) { sent = it }
        data.load(PageTarget.game("den", "b".repeat(64)), online = true)
        while (work.isNotEmpty()) work.removeFirst()()
        assertEquals(false, sent)
    }
}
