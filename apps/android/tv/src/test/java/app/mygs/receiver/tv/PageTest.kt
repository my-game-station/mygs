package app.mygs.receiver.tv

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import app.mygs.core.library.*
import app.mygs.core.panel.*
import app.mygs.core.settings.*
import app.mygs.core.stream.*
import app.mygs.ui.*

class PageTest {
    @Test
    fun parsesServedPageWithTypedValuesAndOptionalFields() {
        val page = parsePage(served)
        assertEquals("abcdef0123456789", page.revision)
        assertEquals(PageSource("extension", "kytyps5", "KytyPS5", listOf("emulator")), page.source)
        assertEquals("9f3c0d1e2a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f9a0b1c2d3e4f", page.game)
        assertEquals(listOf("77c1e0a2b9d40f13", "e1f2a3b4c5d6e7f8"), page.sections.map { it.revision })

        val items = page.sections.flatMap { it.items }.associateBy { it.id }
        assertEquals(true, items.getValue("vsync").value)
        assertFalse(items.getValue("vsync").remote)
        assertEquals("device", items.getValue("vsync").from)
        assertEquals(4294967297L, items.getValue("scale").value)
        assertEquals(0L, items.getValue("scale").raw.pageLong("min"))
        assertEquals(4294967298L, items.getValue("scale").raw.pageLong("max"))
        assertEquals(listOf(-4294967296L, 4294967297L), items.getValue("window").value)
        assertNull(items.getValue("colour").value)
        assertSame(JSONObject.NULL, items.getValue("colour").raw.get("value"))
        assertNull(items.getValue("colour").help)
        assertEquals("future", items.getValue("future").kind)
        assertEquals(mapOf("coordinates" to listOf(1L, null, "2")), items.getValue("future").value)
        assertEquals("job-42", items.getValue("download").jobId)

        val support = page.standard.getValue("display.fps")
        assertEquals("live", support.live)
        assertEquals(30L, support.min)
        assertEquals(120L, support.max)
        assertEquals(listOf(30L, 60L, 120L), support.values)
        assertNull(support.method)

        assertSame(JSONObject.NULL, encodePageValue(null))
        val encoded = JSONObject().put("changes", encodePageValue(listOf(4294967297L, true, null)))
        val changes = JSONObject(encoded.toString()).getJSONArray("changes")
        assertEquals(4294967297L, changes.getLong(0))
        assertEquals(true, changes.get(1))
        assertSame(JSONObject.NULL, changes.get(2))
    }

    @Test
    fun visibilityComparesTypedValuesAcrossSections() {
        val page = parsePage(
            """
            {"sections":[
              {"id":"dependencies","surface":"panel","items":[
                {"id":"enabled","kind":"switch","label":"Enabled","value":true},
                {"id":"string","kind":"choice","label":"String","value":"true"}
              ]},
              {"id":"conditional","surface":"panel","revision":"aabbccddeeff0011","items":[
                {"id":"match","kind":"info","label":"Match","text":"On","visible_if":{"key":"enabled","equals":true}},
                {"id":"different","kind":"info","label":"Different","text":"Off","visible_if":{"key":"string","equals":true}},
                {"id":"missing","kind":"info","label":"Missing","text":"Off","visible_if":{"key":"absent","equals":null}}
              ]},
              {"id":"empty","surface":"panel","items":[
                {"id":"hidden","kind":"info","label":"Hidden","text":"Off","visible_if":{"key":"enabled","equals":false}}
              ]}
            ]}
            """.trimIndent(),
        )

        val sections = page.sectionsFor("panel")
        assertEquals(listOf("dependencies", "conditional"), sections.map { it.id })
        assertEquals("aabbccddeeff0011", sections.last().revision)
        assertEquals(listOf("match"), sections.last().items.map { it.id })
    }

    @Test
    fun overlayUsesOnlyItsSurfaceAndLocksNonLiveValues() {
        val page = parsePage(
            """
            {"sections":[
              {"id":"panel","surface":"panel","items":[{"id":"panel-item","kind":"switch","label":"Panel"}]},
              {"id":"overlay","surface":"overlay","items":[
                {"id":"speed","kind":"number","label":"Speed","scope":"game_on_device","restart":"live","value":1},
                {"id":"sync","kind":"switch","label":"Sync","scope":"device","value":true},
                {"id":"scale","kind":"slider","label":"Scale","scope":"game","restart":"reconnect","min":50,"max":200,"value":100},
                {"id":"machine","kind":"switch","label":"Machine","scope":"machine","restart":"live","value":true},
                {"id":"path","kind":"path","label":"Path"},
                {"id":"list","kind":"list","label":"List"},
                {"id":"secret","kind":"secret","label":"Secret"},
                {"id":"future","kind":"future","label":"Future"}
              ]}
            ]}
            """.trimIndent(),
        )

        val section = page.sectionsFor("overlay").single()
        assertEquals("overlay", section.id)
        assertEquals(listOf("speed", "sync", "scale", "machine"), section.items.map { it.id })
        val (live, sync, scale, machine) = section.items
        assertTrue(live.canEditPageValue())
        assertEquals(1L, live.value)
        assertEquals("Next start", sync.disabledReason)
        assertEquals(true, sync.value)
        assertEquals("Next start", scale.disabledReason)
        assertFalse(sync.canEditPageValue())
        assertFalse(scale.canEditPageValue())
        assertFalse(machine.canEditPageValue())
        assertNull(page.sections.single { it.id == "overlay" }.items.single { it.id == "sync" }.disabledReason)
    }

    @Test
    fun pageIconAcceptsOnlySuccessfulPngAndWebp() {
        assertTrue(acceptsPageIcon(200, "image/png"))
        assertTrue(acceptsPageIcon(200, "image/webp"))
        assertFalse(acceptsPageIcon(200, "image/svg+xml"))
        assertFalse(acceptsPageIcon(404, "image/png"))
    }

    @Test
    fun lockedHiddenCardDoesNotExposeAnImageKey() {
        val card = JSONObject("""{"id":"secret","image":"1234567890abcdef","hidden":true,"unlocked":false}""")
        assertNull(card.pageCardImage())
        assertEquals("1234567890abcdef", card.put("unlocked", true).pageCardImage())
        assertEquals("1234567890abcdef", card.put("unlocked", false).put("hidden", false).pageCardImage())
    }

    @Test
    fun pairedReferencePageExposesSectionsAndRecordsById() {
        val game = "ab".repeat(32)
        val page = parsePage(
            """
            {"revision":"abcdef0123456789","game":"$game",
             "source":{"kind":"extension","id":"testemu","name":"Test","roles":["emulator"]},
             "sections":[
               {"id":"test.cheats","surface":"panel","tab":"source","revision":"77c1e0a2b9d40f13","items":[
                 {"id":"cheats","kind":"toggle_list","label":"Cheats","scope":"game","value":["health"],
                  "entries":[{"id":"health","label":"Health"}]}
               ]},
               {"id":"test.content","surface":"panel","tab":"about","items":[
                 {"id":"content","kind":"rows","label":"Additional content",
                  "rows":[{"id":"bonus","label":"Bonus pack","value":"Installed"}]}
               ]},
               {"id":"test.trophies","surface":"banner","items":[
                 {"id":"trophies","kind":"cards","label":"Trophies","cards":[
                   {"id":"0-1","label":"Visible","image":"0068d2a62945f51a","unlocked":false},
                   {"id":"0-2","label":"Open","image":"65aa51377df6a8f7","unlocked":true},
                   {"id":"0-3","label":"Secret","hidden":true,"unlocked":false}
                 ]}
               ]},
               {"id":"test.variants","surface":"menu","items":[
                 {"id":"cheats.fetch","kind":"button","label":"Fetch cheats","remote":true},
                 {"id":"launch.cheats","kind":"button","label":"Launch with cheats","remote":true,"launch":true}
               ]}
             ]}
            """.trimIndent(),
        )

        assertEquals(game, page.game)
        val tabs = pageTabs(page).associateBy { it.id }
        assertEquals("Test", tabs.getValue("source").label)
        val toggle = tabs.getValue("source").sections.single().items.single()
        assertEquals("cheats", toggle.id)
        assertEquals("toggle_list", toggle.kind)
        assertTrue(toggle.canEditPageValue())
        assertEquals(listOf("health"), toggle.value)
        assertEquals("health", toggle.raw.pageObjects("entries").single().getString("id"))
        val content = tabs.getValue("about").sections.single().items.single()
        assertEquals("rows", content.kind)
        assertEquals("Installed", content.raw.pageObjects("rows").single().getString("value"))
        assertFalse(content.raw.has("folder"))
        val trophies = page.sectionsFor("banner").single().items.single()
        assertEquals("cards", trophies.kind)
        assertEquals(
            listOf("0068d2a62945f51a", "65aa51377df6a8f7", null),
            trophies.raw.pageObjects("cards").map { it.pageCardImage() },
        )
        val buttons = page.sectionsFor("menu").single().items
        assertEquals(listOf("cheats.fetch", "launch.cheats"), buttons.map { it.id })
        assertTrue(buttons.all { it.canPressPageButton() })
        assertTrue(buttons.last().raw.getBoolean("launch"))
    }

    @Test
    fun pairedLocalPageCarriesTheStandardMapWithoutSourceSections() {
        val game = "ad266c03a7ef8a782d738c71e9f07cb08b97ca7e5ee598c79b7e05233daf9deb"
        val page = parsePage(
            """{"revision":"abcdef0123456789","game":"$game",
               "source":{"kind":"local","id":"local","name":"Local"},"sections":[],
               "standard":{"display.fps":{
                 "level":"honoured","live":"next_launch","applier":"mygs",
                 "values":[30,60,120],"min":30,"max":120
               }}}""",
        )
        assertEquals(PageSource("local", "local", "Local", emptyList()), page.source)
        assertEquals(game, page.game)
        assertTrue(page.sections.isEmpty())
        assertEquals(
            PageSupport("honoured", "next_launch", "mygs", listOf(30L, 60L, 120L), 30L, 120L, null),
            page.standard.getValue("display.fps"),
        )
    }

    @Test
    fun pageProgressUsesOnlyTheBoundJobId() {
        val game = "ab".repeat(32)
        val jobId = "0b9c2f8e-2d5c-4a43-9d0e-6f1b2c3d4e5f"
        val item = parsePage(
            """{"game":"$game","sections":[{"id":"banner","surface":"banner","items":[
                {"id":"progress","kind":"progress","label":"Build","job":"build","job_id":"$jobId","percent":95,
                 "progress":{"fraction":0.95},"stage":{"word":"Wrong stage"}}
            ]}]}""",
        ).sections.single().items.single()
        val jobs = parseJobs(
            """{"jobs":[
                {"id":"build","category":"game","phase":{"state":"running"},"progress":{"fraction":0.8},
                 "stage":{"word":"Checking"}},
                {"id":"$jobId","kind":"extension","store":"testemu","game_id":"$game",
                 "category":"game","phase":{"state":"running"},"progress":{"done":120,"total":400,"fraction":null},
                 "stage":{"index":1,"count":3,"word":"Relinking","unit":"files"},"status":"Relinking",
                 "extension":{"item":"build","label":"Build game files","game":"$game"}}
            ],"summary":{}}""",
        ).associateBy { it.id }
        val bound = requireNotNull(item.boundPageJob(jobs::get))
        assertEquals(jobId, bound.id)
        assertEquals("game", bound.category)
        assertEquals(TvJobExtension("build", "Build game files", game), bound.extension)
        assertEquals(CoverStatus("Relinking", 30, Tone.RUNNING), coverStatus(bound))
        assertNull(item.copy(jobId = null).boundPageJob(jobs::get))
        assertNull(item.copy(jobId = "missing").boundPageJob(jobs::get))
    }

    @Test
    fun pageButtonDispatchRequiresAvailabilityAndConfirmation() {
        val button = parsePage(
            """{"sections":[{"id":"hero","surface":"hero","items":[
                {"id":"build","kind":"button","label":"Build","remote":true,"job":true,"confirm":"Build game files?"}
            ]}]}""",
        ).sections.single().items.single()
        var presses = 0
        val press = { presses += 1 }
        button.copy(disabledReason = "Busy").dispatchPageButton(true, press)
        button.copy(jobId = "bound", remote = false).dispatchPageButton(true, press)
        button.copy(jobId = "bound", disabledReason = "Running").dispatchPageButton(true, press)
        button.dispatchPageButton(false, press)
        assertEquals(0, presses)
        button.copy(jobId = "finished").dispatchPageButton(true, press)
        assertEquals(1, presses)
    }

    @Test
    fun gamePageUsesOnlyCurrentCopyAndRetainsA304() {
        val a = PageTarget.game("den", "a".repeat(64))
        val b = PageTarget.game("deck", a.id)
        val reads = mutableListOf<Triple<String, String, String?>>()
        var unavailable = false
        val work = mutableListOf<() -> Unit>()
        val ui = mutableListOf<() -> Unit>()
        val data = GamePanelData({ host, method, path, _, etag ->
            assertEquals("GET", method)
            reads += Triple(host, path, etag)
            when {
                host == "den" -> PanelReply(200, settingPage("den-page", "den-section", 1, a.id))
                unavailable -> PanelReply(503, "")
                etag == "deck-page" -> PanelReply(304, "")
                else -> PanelReply(200, settingPage("deck-page", "deck-section", 2, b.id))
            }
        }, { work += it }, { ui += it }, {}, {})

        data.load(a, online = true)
        work.removeAt(0)()
        data.load(b, online = true)
        work.removeAt(0)()
        ui.removeAt(1)()
        val accepted = data.page
        assertEquals("deck-page", accepted?.revision)
        ui.removeAt(0)()
        assertSame(accepted, data.page)

        data.load(b, online = true)
        work.removeAt(0)()
        ui.removeAt(0)()
        assertSame(accepted, data.page)
        unavailable = true
        data.load(b, online = true)
        work.removeAt(0)()
        ui.removeAt(0)()
        assertSame(accepted, data.page)
        assertEquals(listOf(
            Triple("den", "/mygs/v1/games/${a.id}/page", null),
            Triple("deck", "/mygs/v1/games/${b.id}/page", null),
            Triple("deck", "/mygs/v1/games/${b.id}/page", "deck-page"),
            Triple("deck", "/mygs/v1/games/${b.id}/page", "deck-page"),
        ), reads)
    }

    @Test
    fun pageEditUsesSectionRevisionAndRefreshesWithoutReplayingAStaleWrite() {
        val target = PageTarget.game("den", "a".repeat(64))
        val requests = mutableListOf<Triple<String, String, String?>>()
        var count = 0
        val data = GamePanelData({ host, method, path, body, etag ->
            assertEquals(target.hostId, host)
            requests += Triple(method, path, body?.toString() ?: etag)
            when (++count) {
                1 -> PanelReply(200, settingPage("page-1", "section-1", 1, target.id))
                2 -> PanelReply(409, """{"error":"page-stale"}""")
                3 -> PanelReply(200, settingPage("page-2", "section-2", 2, target.id))
                4 -> PanelReply(200, settingPage("page-3", "section-3", 3, target.id))
                5 -> PanelReply(409, """{"error":"game-running"}""")
                else -> error("Unexpected request")
            }
        }, { it() }, { it() }, {}, {})
        val base = "/mygs/v1/games/${target.id}"
        data.load(target, online = true)
        data.edit(target, "graphics", "scale", 4294967297L)
        assertEquals(listOf("GET" to "$base/page", "PUT" to "$base/values", "GET" to "$base/page"),
            requests.map { it.first to it.second })
        assertNull(requests[0].third)
        assertJson("""{"section":"graphics","revision":"section-1","values":{"scale":4294967297}}""", requests[1].third)
        assertEquals("page-1", requests[2].third)
        assertEquals("page-stale", data.notice?.code)
        assertEquals(2L, data.page?.sections?.single()?.items?.single()?.value)
        data.edit(target, "graphics", "scale", 3L)
        assertEquals("PUT" to "$base/values", requests.last().let { it.first to it.second })
        assertJson("""{"section":"graphics","revision":"section-2","values":{"scale":3}}""", requests.last().third)
        val accepted = data.page
        data.edit(target, "graphics", "scale", null)
        assertEquals("PUT" to "$base/values", requests.last().let { it.first to it.second })
        assertJson("""{"section":"graphics","revision":"section-3","values":{"scale":null}}""", requests.last().third)
        assertEquals("game-running", data.notice?.code)
        assertSame(accepted, data.page)
        assertEquals(5, requests.size)
    }

    @Test
    fun pageButtonsUseDistinctActionJobAndLaunchPaths() {
        val target = PageTarget.game("den", "a".repeat(64))
        val base = "/mygs/v1/games/${target.id}"
        val requests = mutableListOf<Triple<String, String, String?>>()
        var refreshes = 0
        val launches = mutableListOf<String>()
        val page = """{"revision":"actions","game":"${target.id}","sections":[
          {"id":"verbs","surface":"menu","items":[
            {"id":"ordinary","kind":"button","label":"Run","remote":true},
            {"id":"job","kind":"button","label":"Build","remote":true,"job":true},
            {"id":"alternate","kind":"button","label":"Alternate","remote":true,"launch":true},
            {"id":"owner","kind":"button","label":"Owner"}
          ]}
        ]}"""
        val afterAction = page.replace("actions", "after-action")
        val afterJob = afterAction.replace("after-action", "after-job")
            .replace("\"id\":\"job\"", "\"id\":\"job\",\"job_id\":\"bound-job\"")
        val data = GamePanelData({ _, method, path, body, _ ->
            requests += Triple(method, path, body?.toString())
            when (path) {
                "$base/page" -> PanelReply(200, page)
                "$base/actions/ordinary" -> PanelReply(200, """{"page":$afterAction,"message":"Done"}""")
                "$base/jobs/job" -> PanelReply(200, """{"page":$afterJob,"job":{"id":"bound-job"}}""")
                else -> error("Unexpected request")
            }
        }, { it() }, { it() }, {}, { refreshes++ })
        fun press(id: String) = data.press(target, "verbs", id) { launches += StreamSetup.launchOptions(it).toString() }
        data.load(target, online = true)
        press("ordinary")
        assertEquals("Done", data.note)
        assertEquals("after-action", data.page?.revision)
        press("job")
        assertEquals("after-job", data.page?.revision)
        assertEquals("bound-job", data.page?.sections?.single()?.items?.first { it.id == "job" }?.jobId)
        press("alternate")
        press("owner")
        assertEquals(listOf(
            Triple("GET", "$base/page", null),
            Triple("POST", "$base/actions/ordinary", null),
            Triple("POST", "$base/jobs/job", null),
        ), requests)
        assertJson("""{"launch_action":"alternate"}""", launches.single())
        assertEquals(1, refreshes)
    }

    @Test
    fun extensionSettingsUsePageAndValuesWithoutActionRoutes() {
        val target = PageTarget.extension("den", "kytyps5")
        val requests = mutableListOf<Triple<String, String, String?>>()
        val page = JSONObject(settingPage("page-revision", "stable-section", 1, null)).apply {
            getJSONArray("sections").getJSONObject(0).getJSONArray("items").put(
                JSONObject("""{"id":"owner","kind":"button","label":"Action","remote":true}"""),
            )
        }.toString()
        val data = GamePanelData({ host, method, path, body, _ ->
            assertEquals("den", host)
            requests += Triple(method, path, body?.toString())
            PanelReply(200, page)
        }, { it() }, { it() }, {}, {})
        data.load(target, online = true)
        data.edit(target, "graphics", "scale", 4L)
        data.press(target, "graphics", "owner") { error("Unexpected launch") }
        assertEquals(listOf(
            "GET" to "/mygs/v1/extensions/kytyps5/page",
            "PUT" to "/mygs/v1/extensions/kytyps5/values",
        ), requests.map { it.first to it.second })
        assertNull(requests[0].third)
        assertJson("""{"section":"graphics","revision":"stable-section","values":{"scale":4}}""", requests[1].third)
    }

    private fun assertJson(expected: String, actual: String?) {
        fun fields(json: JSONObject): Map<String, Any?> = json.keys().asSequence().associateWith { key ->
            val value = json.get(key)
            if (value is JSONObject) fields(value) else value
        }
        assertEquals(fields(JSONObject(expected)), actual?.let { fields(JSONObject(it)) })
    }

    private fun settingPage(revision: String, section: String, value: Long, game: String?): String = """
      {"revision":"$revision","game":${game?.let(JSONObject::quote) ?: "null"},
       "sections":[{"id":"graphics","surface":"panel","tab":"source","revision":"$section","items":[
         {"id":"scale","kind":"number","label":"Scale","scope":"device","value":$value}
       ]}]}
    """.trimIndent()

    private val served = """
        {
          "revision":"abcdef0123456789",
          "source":{"kind":"extension","id":"kytyps5","name":"KytyPS5","roles":["emulator"]},
          "game":"9f3c0d1e2a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f9a0b1c2d3e4f",
          "sections":[
            {"id":"graphics","surface":"panel","tab":"source","revision":"77c1e0a2b9d40f13","items":[
              {"id":"vsync","kind":"switch","label":"Vertical sync","scope":"device","value":true,"from":"device"},
              {"id":"scale","kind":"slider","label":"Scale","min":0,"max":4294967298,"value":4294967297},
              {"id":"window","kind":"range","label":"Window","value":[-4294967296,4294967297]},
              {"id":"colour","kind":"colour","label":"Colour","value":null,"help":null,"future_field":{"nested":true}},
              {"id":"future","kind":"future","label":"Future","value":{"coordinates":[1,null,"2"]}}
            ]},
            {"id":"downloads","surface":"banner","revision":"e1f2a3b4c5d6e7f8","items":[
              {"id":"download","kind":"progress","label":"Download","job":"install","job_id":"job-42"}
            ]}
          ],
          "standard":{"display.fps":{
            "level":"honoured","live":"live","applier":"source","values":[30,60,120],"min":30,"max":120
          }}
        }
    """.trimIndent()
}
