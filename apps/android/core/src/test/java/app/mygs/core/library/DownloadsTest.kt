package app.mygs.core.library

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.TimeZone

class DownloadsTest {
    private val base = GameJob("download", "steam", "g1", "running", "", "", "", 0.5f, 100.0, 1, id = "a", category = "downloads", title = "Game")
    private fun row(job: GameJob, detail: String? = null) = JobRow("Den", job, job.title ?: "Job", "", detail, job.fraction)

    @Test
    fun sectionsFollowTheDesktop() {
        val rows = listOf(
            row(base.copy(id = "q2", state = "queued", order = 5)),
            row(base.copy(id = "done-old", state = "completed", updated = 10.0)),
            row(base.copy(id = "paused", state = "paused_by_user", order = 3)),
            row(base.copy(id = "q1", state = "queued", order = 4)),
            row(base.copy(id = "run", order = 2)),
            row(base.copy(id = "done-new", state = "failed", updated = 20.0)),
        )
        val s = downloadSections(rows)
        assertEquals(listOf("run", "paused"), s.now.map { it.job.id })
        assertEquals(listOf("q1", "q2"), s.queued.map { it.job.id })
        assertEquals(listOf("done-new", "done-old"), s.finished.map { it.job.id })
    }

    @Test
    fun finishedRowsSayHowTheyEnded() {
        val done = base.copy(state = "completed", done = 3L shl 30, total = 3L shl 30)
        assertEquals(FinishedParts(Outcome.DONE, "Installed", "3.0 GB"), finishedParts(row(done)))
        assertEquals(FinishedParts(Outcome.DONE, "Verified", ""), finishedParts(row(done.copy(kind = "verify"))))
        assertEquals(FinishedParts(Outcome.DONE, "Updated", "3.0 GB"), finishedParts(row(done.copy(kind = "update"))))
        assertEquals(FinishedParts(Outcome.CANCELLED, "Cancelled", ""), finishedParts(row(done.copy(state = "cancelled"))))
        val failed = done.copy(state = "failed", done = 5L shl 20)
        assertEquals(FinishedParts(Outcome.FAILED, "Failed", "Disk full · 5 MB"), finishedParts(row(failed, "Disk full")))
        assertEquals(FinishedParts(Outcome.FAILED, "Failed", "Update required · 5 MB"),
            finishedParts(row(failed.copy(lastErrorCode = "update-required"))))
    }

    @Test
    fun timesAndSpeeds() {
        val utc = TimeZone.getTimeZone("UTC")
        val now = 1_800_000_000_000L
        assertEquals("Just now", agoText((now - 30_000) / 1000.0, now, utc))
        assertEquals("5 min ago", agoText((now - 5 * 60_000) / 1000.0, now, utc))
        assertEquals("3 h ago", agoText((now - 3 * 3_600_000) / 1000.0, now, utc))
        assertEquals("", etaText(null))
        assertEquals("40 s left", etaText(40))
        assertEquals("2 min left", etaText(61))
        assertEquals("1 h 5 min left", etaText(3900))
        assertEquals("2 h left", etaText(7200))
        assertEquals("12 MB/s", speedText(12L shl 20))
        assertEquals("", speedText(0))
        val running = row(base.copy(rate = 4L shl 20))
        assertEquals("8 MB/s · 2 active", summaryLine(listOf(running, running, row(base.copy(state = "queued")))))
        assertEquals("No active downloads", summaryLine(listOf(row(base.copy(state = "paused_by_user")))))
    }

    @Test
    fun parsesSpeedAndTimeLeft() {
        val job = parseJobs("""{"jobs":[{"id":"a","kind":"download","category":"downloads","phase":{"state":"running"},
            "progress":{"done":1,"total":2,"bytes_per_second":1048576.5,"eta_seconds":30}}]}""").single()
        assertEquals(1048576L, job.rate)
        assertEquals(30L, job.eta)
        assertNull(parseJobs("""{"jobs":[{"id":"a","phase":{"state":"running"},"progress":{"bytes_per_second":null}}]}""").single().rate)
    }

    @Test
    fun coversAndToolArt() {
        val game = Game("Den", "7", "Game", "game", false, false, false, "steam", false, sourceId = "g1")
        assertSame(game, jobGame(base, listOf(game)))
        assertNull(jobGame(base.copy(store = "epic"), listOf(game)))
        assertSame(game, jobGame(base.copy(kind = "extension", gameId = "", extension = TvJobExtension("x", "Build", "7")), listOf(game)))
        // The host keys the job "steam:g1"; a first download's host lacks the game, so another host's copy gives the cover.
        val keyed = base.copy(gameId = "steam:g1")
        assertSame(game, jobGame(keyed, listOf(game)))
        val there = game.copy(hostId = "Other")
        assertSame(there, jobGame(keyed, emptyList(), listOf(there)))
        val named = there.copy(sourceId = "other", name = "game")
        assertSame(named, jobGame(keyed, emptyList(), listOf(named)))
        assertNull(jobGame(keyed.copy(title = "Else"), emptyList(), listOf(named)))
        assertEquals("kytyps5", installedExtension(base.copy(kind = "extension-install", store = "extensions", gameId = "", title = "KytyPS5 0.9.1")))
        val tool = base.copy(kind = "tool_install", gameId = "", store = "")
        assertEquals(ToolArt.UMU, toolArt(tool.copy(title = "umu 1.4.4")))
        assertEquals(ToolArt.PROTON, toolArt(tool.copy(title = "GE-Proton10-25")))
        assertEquals(ToolArt.RUNTIME, toolArt(tool.copy(title = "steamrt4 4.0.2026")))
        assertNull(toolArt(tool.copy(title = "wine-10")))
        assertNull(toolArt(base))
    }

    private val jobs = parseJobs(
        """{"jobs":[
          {"id":"failed","kind":"extension","category":"background","order":3,"title":"Fallback",
           "extension":{"label":"Install extension"},"phase":{"state":"failed"},
           "status":"Conflicting failure","last_error_code":"update-required"},
          {"id":"complete","kind":"download","category":"downloads","order":1,
           "title":"Finished game","phase":{"state":"completed"}},
          {"id":"build","kind":"extension","category":"background","order":4,"title":"Fallback",
           "extension":{"label":"Build game files"},"phase":{"state":"running"},"status":"Building",
           "stage":{"index":1,"count":3,"word":"Relinking","unit":"files"},
           "progress":{"done":120,"total":400,"fraction":null}},
          {"id":"download","kind":"download","category":"downloads","order":2,
           "title":"New game","phase":{"state":"queued"}},
          {"id":"elsewhere","kind":"extension","category":"game","order":0,"phase":{"state":"running"}}
        ]}""",
    )
    private val build = jobs.first { it.id == "build" }
    private val download = jobs.first { it.id == "download" }

    @Test
    fun jobRowsUseHostWordsAndOrder() {
        val rows = jobRows(listOf("Den" to jobs, "Deck" to jobs.reversed()), tidy = false)
        val order = listOf("download", "build", "complete", "failed")
        assertEquals(order + order, rows.map { it.job.id })
        assertEquals(List(4) { "Den" } + List(4) { "Deck" }, rows.map { it.hostId })
        assertEquals("New game", rows.first().title)
        val running = rows[1]
        assertEquals("Build game files", running.title)
        assertEquals("Relinking", running.word)
        assertEquals("120 of 400 files", running.detail)
        assertEquals(0.3f, running.fraction)
        assertEquals("Update required", rows[3].word)
        assertNull(rows[3].detail)
        val failed = rows[3].job.copy(lastErrorCode = null)
        val bytes = build.copy(done = 3L shl 20, total = 8L shl 20, stage = build.stage?.copy(unit = "bytes"))
        val extra = jobRows(listOf("Den" to listOf(failed, bytes)), tidy = false)
        assertEquals("3 MB of 8 MB", extra.first().detail)
        assertEquals("Failed", extra.last().word)
        assertEquals("Conflicting failure", extra.last().detail)
        val withPath = failed.copy(status = "Cannot open /home/example/game")
        assertNull(jobRows(listOf("Den" to listOf(withPath)), tidy = false).single().detail)
    }

    @Test
    fun jobActionsFollowKindAndState() {
        assertEquals(listOf("cancel"), jobActions(build))
        assertEquals(listOf("pause", "cancel"), jobActions(download.copy(state = "running")))
        assertEquals(listOf("resume", "cancel"), jobActions(download.copy(state = "paused_by_user")))
        assertEquals(listOf("cancel"), jobActions(download.copy(kind = "extension-install", state = "running")))
        assertEquals(emptyList<String>(), jobActions(download.copy(state = "completed")))
        assertEquals(emptyList<String>(), jobActions(build.copy(state = "completed")))
        // A stopped job is retried from the TV, an extension job too (the host plans it again).
        for (state in listOf("failed", "cancelled")) {
            assertEquals(listOf("resume"), jobActions(download.copy(state = state)))
            assertEquals(listOf("resume"), jobActions(build.copy(state = state)))
            assertEquals(emptyList<String>(), jobActions(download.copy(kind = "extension-install", state = state)))
        }
    }

    @Test
    fun jobRequestsUseTheSheetRoutes() {
        val extensionCancel = downloadsJobRequest(build, "cancel")!!
        assertEquals("POST", extensionCancel.method)
        assertEquals("/mygs/v1/jobs/build/cancel", extensionCancel.path)
        assertTrue(extensionCancel.body.getBoolean("keepData"))
        assertEquals(1, extensionCancel.body.length())
        val downloadCancel = downloadsJobRequest(download, "cancel")!!
        assertEquals("POST", downloadCancel.method)
        assertEquals("/mygs/v1/jobs/cancel", downloadCancel.path)
        assertEquals("download", downloadCancel.body.getString("id"))
        assertTrue(downloadCancel.body.getBoolean("keepData"))
        assertEquals(2, downloadCancel.body.length())
        assertEquals("/mygs/v1/jobs/pause", downloadsJobRequest(download, "pause")?.path)
        assertEquals("/mygs/v1/jobs/resume", downloadsJobRequest(download.copy(state = "paused_by_user"), "resume")?.path)
        assertNull(downloadsJobRequest(build, "resume"))
        val retry = downloadsJobRequest(build.copy(state = "failed"), "resume")!!
        assertEquals("/mygs/v1/jobs/resume", retry.path)
        assertEquals("build", retry.body.getString("id"))
        val list = downloadsListRequest()
        assertEquals("GET", list.method)
        assertEquals("/mygs/v1/jobs", list.path)
        assertEquals("""["downloads","background"]""", list.body.getJSONArray("categories").toString())
        assertEquals(1, list.body.length())
    }

    @Test
    fun aGameFinishedTwiceShowsOnce() {
        val done = jobs.first { it.id == "complete" }.copy(store = "steam", gameId = "g1", updated = 5.0)
        val verify = done.copy(id = "verify", kind = "verify", store = "epic", gameId = "e1", updated = 9.0)
        val other = done.copy(id = "other", title = "Other game")
        val running = done.copy(id = "again", state = "running")
        val rows = jobRows(listOf("Den" to listOf(done, verify, other, running)), tidy = true)
        assertEquals(listOf("again", "verify", "other"), rows.map { it.job.id })
        // MyGS TV keeps every job.
        assertEquals(4, jobRows(listOf("Den" to listOf(done, verify, other, running)), tidy = false).size)
    }

    @Test
    fun launcherNamesToolsAndSizesCompletedJobsOnce() {
        assertEquals("Steam Runtime 4", friendlyJobTitle("tool_install", "steamrt4 4.0.20261110.268882"))
        assertEquals("Compatibility tool", friendlyJobTitle("tool_install", "umu 1.4.4"))
        assertEquals("KytyPS5", friendlyJobTitle("extension-install", "KytyPS5 0.7.0"))
        assertEquals("GE-Proton10-25", friendlyJobTitle("tool_install", "GE-Proton10-25"))
        // A game keeps its own title, numbers and all.
        assertEquals("Tomb Raider 2013", friendlyJobTitle("download", "Tomb Raider 2013"))
        val tool = download.copy(kind = "tool_install", title = "umu 1.4.4", state = "completed", done = 1L shl 20, total = 1L shl 20)
        val row = jobRows(listOf("Den" to listOf(tool)), tidy = true).single()
        assertEquals("Compatibility tool", row.title)
        assertEquals("1 MB", row.detail)
        // MyGS TV keeps its own words.
        val tv = jobRows(listOf("Den" to listOf(tool)), tidy = false).single()
        assertEquals("umu 1.4.4", tv.title)
        assertEquals("1 MB of 1 MB", tv.detail)
    }

    @Test
    fun aFailedUninstallRowSaysWhyAndOffersNoRetry() {
        val job = GameJob("uninstall", "steam", "steam:620", "failed", "Steam said: /home/me/x", "", "", null, 1.0, 1, "u", "downloads",
            lastErrorCode = "uninstall-by-client", title = "Portal")
        val row = jobRows(listOf("Den" to listOf(job)), tidy = false).single()
        assertEquals("Uninstall it in Steam", row.detail)
        assertEquals("Uninstall it in Steam", finishedParts(row).detail)
        assertEquals(emptyList<String>(), jobActions(job))
    }
}
