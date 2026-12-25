package app.mygs.core.panel

import org.junit.Assert.*
import org.junit.Test

class PageReadCacheTest {
    private val target = PageTarget.game("den", "game")
    private val body = """{"revision":"p1","game":"game","sections":[{"id":"s","surface":"panel","revision":"r1","items":[{"id":"a","kind":"number","label":"A","scope":"device","value":1}]}]}"""

    @Test fun reopeningShowsTheCacheAndWaitsForValidationBeforeEditing() {
        val cache = PageReadCache()
        val work = ArrayDeque<() -> Unit>()
        val requests = mutableListOf<Pair<String, String?>>()
        fun panel() = GamePanelData({ _, method, _, json, revision ->
            requests += method to (revision ?: json?.optString("revision"))
            when {
                method == "PUT" -> PanelReply(200, body)
                revision == "p1" -> PanelReply(304, "")
                else -> PanelReply(200, body)
            }
        }, { work.addLast(it) }, { it() }, {}, {}, cache, "en")
        panel().apply { load(target, true); work.removeFirst()(); close() }
        val reopened = panel()
        assertEquals("p1", reopened.pageFor(target)?.revision)
        reopened.load(target, true)
        reopened.edit(target, "s", "a", 2L)
        assertEquals(1, work.size)
        work.removeFirst()()
        work.removeFirst()()
        assertEquals(listOf("GET" to null, "GET" to "p1", "PUT" to "r1"), requests)
    }

    @Test fun failedValidationCannotSendCachedSettings() {
        val cache = PageReadCache()
        val work = ArrayDeque<() -> Unit>()
        fun panel(reply: PanelReply?, calls: MutableList<String>) =
            GamePanelData({ _, method, _, _, _ -> calls += method; reply }, { work.addLast(it) }, { it() }, {}, {}, cache, "en")
        val calls = mutableListOf<String>()
        panel(PanelReply(200, body), calls).load(target, true)
        work.removeFirst()()
        val reopened = panel(null, calls)
        reopened.load(target, true)
        reopened.edit(target, "s", "a", 2L)
        work.removeFirst()()
        assertEquals(listOf("GET", "GET"), calls)
        assertTrue(work.isEmpty())
        assertEquals(1L, reopened.pageFor(target)?.sections?.single()?.items?.single()?.value)
    }

    @Test fun concurrentReadersShareOneRequestAndTheCacheIsScopedAndBounded() {
        val cache = PageReadCache(capacity = 2)
        val work = ArrayDeque<() -> Unit>()
        var reads = 0
        fun panel(locale: String) = GamePanelData({ _, _, _, _, _ -> reads++; PanelReply(200, body.replace("\"game\":\"game\",", "")) },
            { work.addLast(it) }, { it() }, {}, {}, cache, locale)
        val first = panel("en")
        val second = panel("en")
        val completions = mutableListOf<Boolean>()
        first.load(target, true, completions::add)
        first.load(target, true, completions::add)
        second.load(target, true, completions::add)
        assertEquals(1, work.size)
        first.close()
        work.removeFirst()()
        assertEquals(1, reads)
        assertEquals(listOf(false, false, true), completions)
        assertNull(first.page)
        assertEquals("p1", second.page?.revision)
        assertNull(panel("fr").pageFor(target))
        assertNull(panel("en").pageFor(PageTarget.game("other", target.id)))
        assertNull(panel("en").pageFor(PageTarget.game(target.hostId, "other")))
        panel("fr").load(target, true); work.removeFirst()()
        panel("en").load(PageTarget.game("other", target.id), true); work.removeFirst()()
        assertNull(panel("en").pageFor(target))
    }

    @Test fun aPageOpenedAgainShowsTheValueJustChanged() {
        val cache = PageReadCache()
        val work = ArrayDeque<() -> Unit>()
        val changed = body.replace("\"value\":1", "\"value\":2").replace("p1", "p2")
        fun panel() = GamePanelData({ _, method, _, _, revision ->
            if (method == "PUT") PanelReply(200, changed) else if (revision == "p2") PanelReply(304, "") else PanelReply(200, body)
        }, { work.addLast(it) }, { it() }, {}, {}, cache, "en")
        // Left before the answer came, too.
        panel().apply { load(target, true); work.removeFirst()(); edit(target, "s", "a", 2L); close(); work.removeFirst()() }
        assertEquals(2L, panel().pageFor(target)?.sections?.single()?.items?.single()?.value)
    }
}
