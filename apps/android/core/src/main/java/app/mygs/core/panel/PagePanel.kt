package app.mygs.core.panel

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import org.json.JSONObject
import app.mygs.core.library.*
import app.mygs.core.settings.AppLanguage

@ConsistentCopyVisibility
data class PageTarget private constructor(val hostId: String, val id: String, val isGame: Boolean) {
    val path = "/mygs/v1/${if (isGame) "games" else "extensions"}/$id"

    companion object {
        fun game(hostId: String, id: String) = PageTarget(hostId, id, true)
        fun extension(hostId: String, id: String) = PageTarget(hostId, id, false)
    }
}

data class PanelReply(val status: Int, val text: String, val etag: String? = null)
data class PageNotice(val code: String?, val text: String)
typealias PageFeature = (host: String, method: String, path: String, body: JSONObject?, etag: String?) -> PanelReply?

fun LibraryModel.pageFeature(host: String, method: String, path: String, body: JSONObject?, etag: String?) =
    feature(host, method, path, body, etag)?.let { PanelReply(it.status, String(it.body, Charsets.UTF_8), it.etag?.ifEmpty { null }) }

/** Recent host snapshots and their in-flight reads. The panel calls this on the UI thread. */
class PageReadCache(private val capacity: Int = 6) {
    internal data class Key(val target: PageTarget, val locale: String)
    private data class Read(val key: Key, val revision: String?)
    private val pages = LinkedHashMap<Key, Page>(capacity, 0.75f, true)
    private val pending = mutableMapOf<Read, MutableList<(Page?, Boolean) -> Unit>>()

    internal operator fun get(key: Key): Page? = pages[key]

    /** The newest page a host sent for [key]: read, or the answer to a change. */
    internal fun put(key: Key, page: Page) {
        pages[key] = page
        if (pages.size > capacity) pages.remove(pages.keys.first())
    }

    internal fun read(key: Key, revision: String?, done: (Page?, Boolean) -> Unit,
                      start: ((Page?, Boolean) -> Unit) -> Unit) {
        val read = Read(key, revision)
        pending[read]?.let { it.add(done); return }
        pending[read] = mutableListOf(done)
        start { page, unchanged ->
            if (page != null) {
                put(key, page)
            }
            pending.remove(read)?.forEach { it(page, unchanged) }
        }
    }
}

/** The accepted page and pending gestures for one visible copy. State and queues belong to the UI thread. */
class GamePanelData(
    private val call: PageFeature,
    private val submit: (() -> Unit) -> Unit,
    private val post: (() -> Unit) -> Unit,
    private val refused: () -> Unit,
    private val refreshJobs: () -> Unit,
    private val cache: PageReadCache? = null,
    private val locale: String = AppLanguage.tag,
) {

    var page by mutableStateOf<Page?>(null)
        private set
    var notice by mutableStateOf<PageNotice?>(null)
        private set
    var note: String?
        get() = notice?.text
        set(value) { notice = value?.let { PageNotice(null, it) } }
    var tab by mutableStateOf<String?>(null)

    private var selected by mutableStateOf<PageTarget?>(null)
    private var generation = 0
    private var online = false
    private var recovering = false
    private var validated = false
    private val loads = mutableMapOf<Int, MutableList<(Boolean) -> Unit>>()
    private class Draft(val value: Any?)
    private val drafts = mutableStateMapOf<Pair<String, String>, Draft>()
    private val queues = mutableMapOf<PageTarget, ArrayDeque<() -> Unit>>()

    fun pageFor(target: PageTarget): Page? {
        val accepted = (if (selected == target) page else cached(target)) ?: return null
        if (drafts.isEmpty()) return accepted
        return accepted.copy(sections = accepted.sections.map { section ->
            section.copy(items = section.items.map { item ->
                drafts[section.id to item.id]?.let { item.copy(value = it.value) } ?: item
            })
        })
    }

    fun close() = select(null)

    private fun select(target: PageTarget?) {
        if (selected == target) return
        selected = target
        generation++
        page = target?.let(::cached)
        validated = false
        notice = null
        tab = null
        recovering = false
        drafts.clear()
    }

    /** Reads retain the accepted snapshot on 304 and on a failed response. */
    fun load(target: PageTarget, online: Boolean, done: (Boolean) -> Unit = {}) {
        select(target)
        this.online = online
        if (!online) {
            drafts.clear()
            return
        }
        val turn = generation
        loads[turn]?.let { it.add(done); return }
        loads[turn] = mutableListOf(done)
        serial(target, turn, dropped = { finishLoad(turn, false) }) { finish ->
            read(target, turn) { finishLoad(turn, it); finish() }
        }
    }

    private fun finishLoad(turn: Int, accepted: Boolean) {
        loads.remove(turn)?.forEach { it(accepted) }
    }

    fun edit(
        target: PageTarget, sectionId: String, itemId: String, value: Any?,
        debounce: ((() -> Unit) -> Unit)? = null,
    ) {
        if (!canSend(target)) return
        val turn = generation
        val row = sectionId to itemId
        val draft = Draft(value)
        drafts[row] = draft
        notice = null
        val send: () -> Unit = send@{
            if (turn != generation || drafts[row] !== draft) return@send
            serial(target, turn) { finish ->
                val active = findItem(sectionId, itemId)
                if (!canSend(target) || drafts[row] !== draft || active == null ||
                    !active.second.canEditPageValue() || active.first.surface != "panel" ||
                    (!target.isGame && active.second.scope != "device")
                ) {
                    if (drafts[row] === draft) drafts.remove(row)
                    finish()
                    return@serial
                }
                val (section, item) = active
                val body = JSONObject()
                    .put("section", section.id)
                    .put("revision", section.revision)
                    .put("values", JSONObject().put(item.id, JSONObject.wrap(value) ?: JSONObject.NULL))
                submit {
                    val reply = call(target.hostId, "PUT", "${target.path}/values", body, null)
                    val changed = reply.acceptedPage(target)
                    post {
                        if (changed != null) remember(target, changed)
                        if (turn != generation) {
                            finish()
                        } else {
                            if (drafts[row] === draft) drafts.remove(row)
                            if (changed != null) page = changed else fail(reply)
                            if (notice?.code == "page-stale" && changed == null) {
                                // A stale gesture and any gestures based on it need fresh input.
                                drafts.clear()
                                recover(target, turn, finish)
                            } else finish()
                        }
                    }
                }
            }
        }
        if (debounce == null) send() else debounce(send)
    }

    /** The renderer calls this after confirmation. Resolve the served button again before dispatch. */
    fun press(target: PageTarget, sectionId: String, itemId: String, launch: (String) -> Unit) {
        if (!canSend(target)) return
        val turn = generation
        serial(target, turn) { finish ->
            val active = findItem(sectionId, itemId)
            if (!canSend(target) || active == null || !active.second.canPressPageButton()) {
                finish()
                return@serial
            }
            val (section, item) = active
            if (item.raw.optBoolean("launch")) {
                // A game launches from its menu, an extension's launcher from its panel.
                if (section.surface == if (target.isGame) "menu" else "panel") launch(item.id)
                finish()
                return@serial
            }
            // Paired devices run no other extension buttons.
            if (!target.isGame) {
                finish()
                return@serial
            }
            val job = item.raw.optBoolean("job")
            val verb = if (job) "jobs" else "actions"
            submit {
                val reply = call(target.hostId, "POST", "${target.path}/$verb/${item.id}", null, null)
                val envelope = reply?.takeIf { it.status == 200 }?.json()
                val next = envelope?.optJSONObject("page")?.let { decodePage(it, target) }
                post {
                    if (next != null) remember(target, next)
                    if (turn != generation) {
                        // A job started on the old copy still changes the host's job view.
                        if (job && next != null) refreshJobs()
                        finish()
                    } else if (next == null) {
                        fail(reply)
                        if (notice?.code == "job-active" || notice?.code == "page-stale") {
                            if (job) refreshJobs()
                            recover(target, turn, finish)
                        } else finish()
                    } else {
                        page = next
                        note = envelope.pageString("message")
                        if (job) refreshJobs()
                        finish()
                    }
                }
            }
        }
    }

    /** Existing Maintenance controls use the same selected host and discard late replies. */
    fun job(target: PageTarget, action: String, job: GameJob) {
        if (!target.isGame || !canSend(target)) return
        val (path, body) = jobActionRequest(job, action) ?: return
        val turn = generation
        serial(target, turn) { finish ->
            if (!canSend(target)) {
                finish()
                return@serial
            }
            submit {
                val reply = call(target.hostId, "POST", path, body, null)
                post {
                    if (turn == generation) {
                        if (reply?.status == 200) note = null else fail(reply)
                    }
                    refreshJobs()
                    finish()
                }
            }
        }
    }

    /** Asks the copy's host to uninstall [game] after the renderer's confirmation; a refusal shows the host's own words. */
    fun uninstall(target: PageTarget, game: Game, done: (Boolean) -> Unit = {}) {
        if (!target.isGame || !canSend(target)) return done(false)
        val (path, body) = uninstallRequest(game)
        val turn = generation
        serial(target, turn, dropped = { done(false) }) { finish ->
            if (!canSend(target)) {
                done(false)
                finish()
                return@serial
            }
            submit {
                val reply = call(target.hostId, "POST", path, body, null)
                post {
                    if (turn == generation) {
                        when {
                            reply?.status == 200 -> note = null
                            reply != null -> {
                                // The plain line by the typed code, never the host's message.
                                val code = reply.json()?.pageString("error")
                                notice = PageNotice(code, uninstallFailureText(code, game.store?.takeIf { it.isNotEmpty() } ?: game.source))
                                // Already gone is the same outcome as an uninstall, not an error.
                                if (code != "not-installed") refused()
                            }
                            else -> fail(reply)
                        }
                    }
                    done(reply?.status == 200)
                    // Read the library and jobs again now: the job shows at once, an already gone game leaves.
                    refreshJobs()
                    finish()
                }
            }
        }
    }

    private fun canSend(target: PageTarget) = selected == target && online && !recovering

    private fun findItem(sectionId: String, itemId: String): Pair<PageSection, PageItem>? {
        val accepted = page?.takeIf { validated } ?: return null
        val section = accepted.sections.firstOrNull { it.id == sectionId } ?: return null
        val visible = accepted.sectionsFor(section.surface).firstOrNull { it.id == sectionId } ?: return null
        return visible.items.firstOrNull { it.id == itemId }?.let { visible to it }
    }

    /** The page a change came back with is what this page opens with next time, also when it was left meanwhile. */
    private fun remember(target: PageTarget, changed: Page) = cache?.put(PageReadCache.Key(target, locale), changed)

    private fun cached(target: PageTarget) = cache?.get(PageReadCache.Key(target, locale))

    private fun read(target: PageTarget, turn: Int, done: (Boolean) -> Unit) {
        val revision = page?.revision?.takeIf { it.isNotEmpty() }
        val path = "${target.path}/page"
        val start: ((Page?, Boolean) -> Unit) -> Unit = { deliver ->
            submit {
                val body = cache?.let { AppLanguage.pageBody("GET", path, locale) }
                val reply = call(target.hostId, "GET", path, body, revision)
                val next = reply.acceptedPage(target)
                post { deliver(next, reply?.status == 304) }
            }
        }
        val accept: (Page?, Boolean) -> Unit = { next, unchanged ->
            val current = turn == generation && online
            if (current && next != null) page = next
            val accepted = current && (next != null || unchanged && page != null)
            if (accepted) validated = true
            done(accepted)
        }
        if (cache == null) start(accept) else cache.read(PageReadCache.Key(target, locale), revision, accept, start)
    }

    private fun recover(target: PageTarget, turn: Int, finish: () -> Unit) {
        recovering = true
        read(target, turn) {
            if (turn == generation) recovering = false
            finish()
        }
    }

    /** Reads and writes on one copy finish in order. Other copies can load immediately. */
    private fun serial(target: PageTarget, turn: Int, dropped: () -> Unit = {}, run: (() -> Unit) -> Unit) {
        val waiting = queues[target]
        val queue = waiting ?: ArrayDeque<() -> Unit>().also { queues[target] = it }
        fun finish() {
            val next = queue.removeFirstOrNull()
            if (next == null) queues.remove(target) else next()
        }
        val start = { if (turn == generation) run(::finish) else { dropped(); finish() } }
        if (waiting == null) start() else queue.addLast(start)
    }

    private fun PanelReply.json() = runCatching { JSONObject(text) }.getOrNull()
    private fun decodePage(json: JSONObject, target: PageTarget): Page? {
        if (json.optJSONArray("sections") == null || json.pageString("revision").isNullOrEmpty()) return null
        val describedGame = json.pageString("game")
        if (describedGame != null && (!target.isGame || describedGame != target.id)) return null
        return runCatching { parsePage(json.toString()) }.getOrNull()
    }

    private fun PanelReply?.acceptedPage(target: PageTarget) =
        this?.takeIf { it.status == 200 }?.json()?.let { decodePage(it, target) }

    private fun fail(reply: PanelReply?) {
        val error = reply?.json()
        val code = error?.pageString("error")
        val text = when (code) {
            "page-stale" -> "Settings changed. Try again."
            "game-running" -> "Not while the game is running"
            "value-invalid", "read-only-setting", "owner-only", "remote-uninstall-off", "choice-not-offered" -> "This change is unavailable"
            "game-unknown", "extension-unknown", "item-unknown", "not-found" -> "This is no longer available"
            "extension-disabled" -> "The add-on is off"
            "update-required" -> "Update required"
            "extension-unavailable" -> "The add-on is not available"
            "action-failed" -> error.pageString("message") ?: "The action did not finish"
            "job-active" -> "Already in progress"
            "busy" -> "The host is busy"
            else -> if (reply == null) "The host did not answer" else "Not saved"
        }
        notice = PageNotice(code, text)
        refused()
    }
}
