package app.mygs.receiver.tv

import androidx.compose.foundation.background
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.onFocusEvent
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlin.coroutines.resume
import app.mygs.core.library.*
import app.mygs.core.updates.UpdateRow
import app.mygs.ui.*
import app.mygs.receiver.BuildConfig

/**
 * The Downloads tab, laid out as the desktop's Downloads page (DownloadsPage.svelte): a status line, then Downloading
 * now, Queued and Finished, each a list of cards ([DownloadCard]). Jobs of every paired host share the sections, as the
 * desktop's own and remote jobs do; a card names its device only when several hosts have jobs. A newer version of this
 * app stands over everything, also with no job.
 */
@Composable
fun JobsScreen(app: TvApp) {
    val model = app.model
    val active = app.nav.top == Route.Home(Tab.DOWNLOADS)
    val views = model.views
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val unreachable = remember { mutableStateMapOf<String, Boolean>() }
    val busy = remember { mutableStateMapOf<Pair<String, String>, String>() }
    val scope = rememberCoroutineScope()
    var nowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }

    views.forEach { view ->
        val host = view.host
        key(host.id) {
            LaunchedEffect(active, host, view.status, lifecycle) {
                if (!active || view.status != HostStatus.ONLINE || model.frozen) return@LaunchedEffect
                lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
                    while (isActive) {
                        val jobs = model.onJobsWorker { model.jobList(host.id) }
                        if (model.host(host.id) != host) break
                        unreachable[host.id] = jobs == null
                        if (jobs != null) model.downloadJobs[host.id] = jobs
                        nowMs = System.currentTimeMillis()
                        delay(JOBS_READ_MS)
                    }
                }
            }
        }
    }

    // Every other host's games, for a job whose game this host does not list: made again only when a library changes.
    val libraries = views.map { it.host.id to it.games }
    val elsewhere = remember(libraries) { libraries.associate { (id, _) -> id to libraries.filter { it.first != id }.flatMap { it.second } } }

    val visible = views.filter { it.status != HostStatus.REMOVED }
    val rows = jobRows(visible.map { it.host.id to model.downloadJobs[it.host.id].orEmpty() }, tidy = BuildConfig.LAUNCHER)
    val update = app.updates?.row()
    if (rows.isEmpty()) {
        Column(Modifier.fillMaxSize()) {
            update?.let { UpdateLine(it, Modifier.padding(start = TAB_START, end = TAB_START, top = 18.dp)) }
            EmptyDownloads(app, first = update == null, Modifier.weight(1f))
        }
        return
    }
    val sections = downloadSections(rows)
    val several = rows.distinctBy { it.hostId }.size > 1
    val byId = visible.associateBy { it.host.id }
    // The page opens on the first card's first control (the desktop's first row of Downloading now, else Queued).
    val first = (sections.now + sections.queued + sections.finished).first()

    // A cancelled card goes to Finished, far below. Focus stays where it was, on the card that takes its place, unless the user has moved since.
    val order = (sections.now + sections.queued).map { it.focusKey }
    val before = remember { arrayOf(order) }
    val held = remember { HeldCard() }
    LaunchedEffect(order) {
        val was = before[0]
        before[0] = order
        val next = cardAfter(held.key, was, order) ?: return@LaunchedEffect
        repeat(10) {
            withFrameNanos { }
            if (!active || app.nav.overlayOpen || app.ui.lastMoveAt != held.movedAt) return@LaunchedEffect
            val spot = app.nav.spots["downloads"]?.get(next)
            if (spot != null && runCatching { spot.requester.requestFocus() }.getOrDefault(false)) return@LaunchedEffect
        }
    }

    fun LazyListScope.section(id: String, title: String, list: List<JobRow>) {
        if (list.isEmpty()) return
        item(key = "section:$id") {
            Row(Modifier.padding(top = 16.dp, bottom = 4.dp), horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.CenterVertically) {
                Txt(title, Tv.ScreenTitle)
                Txt(list.size.toString(), Tv.Row.copy(color = Tv.Muted))
            }
        }
        items(list, key = { "job:${it.hostId}:${it.job.id}" }) { row ->
            val hostId = row.hostId
            val view = byId[hostId]
            val online = view?.status == HostStatus.ONLINE && unreachable[hostId] != true
            val jobKey = hostId to row.job.id
            JobItem(
                app, row, view?.games.orEmpty(), elsewhere[hostId].orEmpty(),
                device = if (several) view?.host?.name else null,
                offline = !online, now = { nowMs }, first = update == null && row === first, busy = busy[jobKey],
                holds = { held.key = row.focusKey; held.movedAt = app.ui.lastMoveAt },
            ) { button ->
                if (!active || !model.online(hostId) || unreachable[hostId] == true || busy[jobKey] != null) return@JobItem
                busy[jobKey] = button.action
                scope.launch {
                    try {
                        val ok = model.onJobsWorker {
                            when (button.action) {
                                "pause" -> model.pauseJob(hostId, row.job)
                                "resume" -> model.resumeJob(hostId, row.job)
                                else -> model.cancelJob(hostId, row.job)
                            }
                        }
                        if (ok != true) app.ui.cue(Cue.ERROR)
                    } finally {
                        busy.remove(jobKey)
                    }
                }
            }
        }
    }

    LazyColumn(
        Modifier.fillMaxSize().then(if (BuildConfig.LAUNCHER) Modifier.edgeFade(24.dp) else Modifier).focusGroup(),
        state = app.nav.downloadsList,
        contentPadding = PaddingValues(start = TAB_START, end = TAB_START, top = 18.dp, bottom = 40.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        update?.let { item(key = "update") { UpdateLine(it) } }
        item(key = "summary") { Txt(summaryLine(rows), Tv.Row.copy(color = Tv.Muted)) }
        section("now", "Downloading now", sections.now)
        section("queued", "Queued", sections.queued)
        section("finished", "Finished", sections.finished)
    }
}

/** The newer version of this app: what it is or how far its update came, and its button, which keeps its place and focus meanwhile. */
@Composable
private fun UpdateLine(row: UpdateRow, modifier: Modifier = Modifier) {
    Row(modifier.fillMaxWidth().clip(RoundedCornerShape(Tv.CardRadius)).background(Tv.Surface).padding(horizontal = 20.dp, vertical = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(20.dp), verticalAlignment = Alignment.CenterVertically) {
        Txt(row.text, Tv.ScreenTitle, Modifier.weight(1f))
        TvButton(row.button, { row.act?.invoke() }, Modifier.remembered("downloads", "update", first = true), busy = row.act == null)
    }
}

/** The desktop's empty page: the icon, one line and the way to the games. */
@Composable
private fun EmptyDownloads(app: TvApp, first: Boolean, modifier: Modifier) {
    val launcher = BuildConfig.LAUNCHER
    Column(modifier.fillMaxWidth().padding(bottom = 48.dp), Arrangement.spacedBy(16.dp, Alignment.CenterVertically),
        Alignment.CenterHorizontally) {
        GlyphIcon(Glyph.DOWNLOAD, 40.dp, Tv.Muted)
        Txt("No downloads", Tv.ItemTitle)
        TvButton(if (launcher) "Open Home" else "Open Library", { app.nav.home(Tab.LIBRARY) },
            Modifier.remembered("downloads", "empty", first = first), glyph = Tab.LIBRARY.glyph())
    }
}

private suspend fun <T> LibraryModel.onJobsWorker(block: () -> T): T? =
    suspendCancellableCoroutine { continuation ->
        submit {
            if (continuation.isActive) continuation.resume(runCatching(block).getOrNull())
        }
    }

/** The card with focus, and the user's last move when it got it. */
private class HeldCard(var key: String? = null, var movedAt: Long = 0L)

/** A card's name in the page's focus memory. */
internal val JobRow.focusKey get() = "$hostId:${job.id}"

/** The card to focus once the [held] one has left the cards still at work: the next of those that stood after it, else the one before. */
internal fun cardAfter(held: String?, was: List<String>, now: List<String>): String? {
    val at = was.indexOf(held)
    if (at < 0 || held in now) return null
    return (was.drop(at + 1) + was.take(at).asReversed()).firstOrNull { it in now }
}

/** One card and its Cancel question: a cancel asks first. [holds] hears when the card, or a press in it, has focus. */
@Composable
private fun JobItem(
    app: TvApp, row: JobRow, games: List<Game>, elsewhere: List<Game>, device: String?, offline: Boolean, now: () -> Long, first: Boolean,
    busy: String?, holds: () -> Unit, act: (CardButton) -> Unit,
) {
    val focus = remember { FocusRequester() }
    var confirm by remember { mutableStateOf(false) }
    val buttons = cardButtons(row.job, !offline)
    val canCancel = buttons.any { it.action == "cancel" }

    // The job ended while the question stood: Cancel went with it, so the card's first control has focus.
    LaunchedEffect(canCancel) {
        if (!canCancel && confirm) {
            confirm = false
            withFrameNanos { }
            runCatching { focus.requestFocus() }
        }
    }

    DownloadCard(app, row, remember(row.job, games, elsewhere) { jobGame(row.job, games, elsewhere) }, device, offline, buttons, now, first, busy, focus,
        Modifier.onFocusEvent { if (it.hasFocus) holds() }) { b ->
        if (busy == null) {
            if (b.action == "cancel") confirm = true else act(b)
        }
    }

    if (confirm && canCancel) CancelWindow(row.title, row.job, { confirm = false }) {
        confirm = false
        holds()
        act(buttons.first { it.action == "cancel" })
    }
}
