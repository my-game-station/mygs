package app.mygs.core.settings

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.mygs.core.panel.Page
import app.mygs.core.panel.PageFeature
import app.mygs.core.panel.PanelReply
import app.mygs.core.panel.pageString
import app.mygs.core.panel.parsePage
import org.json.JSONObject

/**
 * The host's Settings pages for this device's [form] ("phone" or "tv"), host-described UI stage 1: read from the first
 * online host that serves them, with this device's facts and values, and kept in [cache] per language. The rows always
 * show this device's own values. A chosen value is kept by [settings] at once, in the same pref as before, so a stream
 * started or an app closed while a host is slow has it; the write then goes to the host, which checks it. A refused one
 * is put back, and its row says so. A host that does not answer, or is too old to know the route, counts as no host for
 * that page: the cached (or [bundled]) page is drawn and the value stays. [applied] runs after a value is kept or put
 * back, for what applies it now (the interface sounds).
 *
 * One request per page is out at a time, so replies are taken in order. All state is on the UI thread.
 */
class DescribedSettings(
    private val form: String,
    private val call: PageFeature,
    /** Online hosts, group order: id to name. */
    private val hosts: () -> List<Pair<String, String>>,
    private val cache: DescribedCache,
    private val settings: ClientSettings,
    private val facts: () -> JSONObject,
    /** A page's bundled description (Task 9 `assets/settings/<form>.json`), or null. */
    private val bundled: (String) -> String?,
    private val submit: (() -> Unit) -> Unit,
    private val post: (() -> Unit) -> Unit,
    private val applied: (String, Any?) -> Unit = { _, _ -> },
) {
    /** The host the open page came from, by name; null before any page was served. */
    var host by mutableStateOf<String?>(null)
        private set
    /** The last reply by [key]. */
    private val served = mutableStateMapOf<String, String>()
    private val offline = HashMap<String, String>()
    /** Bumped when a value changes here, so the rows show it. */
    private var revision by mutableStateOf(0)

    /** A change a host has not taken yet: [before] is the registry value it replaces, which [undo] puts back, and [kept] the one this device holds since. */
    private class Pending(val write: DescribedWrite, var before: Any?, var undo: () -> Unit) {
        var kept: Any? = null
        var sent = 0
    }
    private class Lane {
        var busy = false
        var read = false
        /** The latest value chosen per item, until a host has answered for it or none can. */
        val pending = LinkedHashMap<String, Pending>()
        /** Hosts that could not serve the page since it was last opened. */
        val without = HashSet<String>()
    }
    private val lanes = HashMap<String, Lane>()
    /** Items whose last change the host refused, until they are changed again. */
    private val refused = HashSet<String>()
    private fun lane(page: String) = lanes.getOrPut(page) { Lane() }

    private fun path(page: String) = "/mygs/v1/settings/pages/$page"
    private fun key(page: String, locale: String = AppLanguage.tag) = "$form:$page:$locale"
    private fun value(id: String) = settings.registryValues()[id]
    /** [pending]'s value is still this device's: nothing outside the served rows changed it since. */
    private fun stands(pending: Pending) = value(pending.write.id) == pending.kept

    /** The reply drawn for [page] in the app's language: served, else cached, else bundled. */
    private fun drawn(page: String): String? = key(page).let { key ->
        served[key] ?: offline[key] ?: (cache.load(key)?.takeIf { pageOf(it) != null } ?: bundled(page)?.let { JSONObject().put("page", JSONObject(it)).toString() })?.also { offline[key] = it }
    }

    /** Reads [page] from the first online host that serves it; with none, the cached or bundled page stays drawn. */
    fun load(page: String) {
        lane(page).run { without.clear(); read = true }
        next(page)
    }

    /** [page]'s rows, or null before anything was served, cached or bundled. */
    fun groups(page: String): List<RowGroup>? {
        revision
        val values = settings.registryValues() + lane(page).pending.mapValues { it.value.write.value }
        return describedGroups(withValues(drawn(page) ?: return null, values) ?: return null, host ?: "the host") { w ->
            // A newer value takes the place of one not answered yet, and still replaces what the host last knew.
            val pending = lane(page).pending
            val now = pending[w.id]?.takeIf(::stands)?.let { Pending(w, it.before, it.undo) } ?: Pending(w, value(w.id), settings.undo(w.id))
            pending[w.id] = now
            refused -= w.id
            keep(w.id, w.value)
            now.kept = value(w.id)
            next(page)
        }?.onEach { group -> group.all.forEach { if (it.key in refused) it.failed = "The host refused this change" } }
    }

    /** Sends [page]'s next request, a read before a write, unless one is out. */
    private fun next(page: String) {
        val lane = lane(page)
        if (lane.busy) return
        val hosts = hosts().map { it.first }.filter { it !in lane.without }
        if (hosts.isEmpty()) {
            lane.read = false
            // No host: the drawn page offered the values, so what this device kept stands.
            lane.pending.clear()
            revision++
            return
        }
        val write = if (lane.read) null else lane.pending.values.firstOrNull() ?: return
        lane.read = false
        val locale = AppLanguage.tag
        val body = JSONObject().put("form", form).put("facts", facts()).put("deviceValues", settings.deviceValuesJson()).put("locale", locale)
        // The host's revisions hash these values: one it has not taken yet goes as the value it replaces.
        lane.pending.values.forEach { if (it.write.id in settings.registryValues()) body.getJSONObject("deviceValues").put(it.write.id, it.before ?: JSONObject.NULL) }
        write?.run {
            sent++
            val section = drawn(page)?.let(::pageOf)?.sections?.firstOrNull { s -> s.items.any { it.id == this.write.id } }
            body.put("section", section?.id ?: this.write.section).put("revision", section?.revision ?: this.write.revision)
                .put("id", this.write.id).put("value", this.write.value ?: JSONObject.NULL)
        }
        lane.busy = true
        submit {
            val without = mutableListOf<String>()
            val answer = hosts.firstNotNullOfOrNull { id ->
                runCatching { call(id, if (write == null) "GET" else "PUT", path(page), body, null) }.getOrNull()?.takeIf(::answersPages)?.let { id to it }
                    .also { if (it == null) without += id }
            }
            post {
                lane.busy = false
                lane.without += without
                answer?.let { (id, reply) ->
                    if (reply.status == 200) serve(key(page, locale), reply.text)
                    if (write != null) written(lane, id, write, describedReply(reply.status, reply.text))
                }
                next(page)
            }
        }
    }

    private fun serve(key: String, reply: String) {
        served[key] = reply
        cache.save(key, reply)
        JSONObject(reply).pageString("host")?.let { host = it }
    }

    private fun written(lane: Lane, from: String, sent: Pending, reply: DescribedReply) {
        val id = sent.write.id
        val now = lane.pending[id]
        when (reply) {
            is DescribedReply.Updated -> when {
                // Changed outside the served rows meanwhile: that value stays.
                now == null || !stands(now) -> lane.read = true
                reply.store != "device" -> {}
                now !== sent -> { now.before = reply.value; now.undo = { settings.applyRegistry(id, reply.value) } }
                "${reply.value}" != "${now.kept}" -> keep(id, reply.value)
            }
            // Read the page again, then send it again; a host whose page never settles is no host for it.
            DescribedReply.Stale -> {
                if (sent.sent < 3) lane.read = true else { lane.without += from; sent.sent = 0 }
                return
            }
            // The value itself was refused: the one before it again, and the page as the host has it now.
            is DescribedReply.Refused -> {
                lane.read = true
                if (now === sent && stands(sent)) { sent.undo(); applied(id, value(id)); refused += id }
            }
        }
        if (now === sent) lane.pending.remove(id)
        revision++
    }

    private fun keep(id: String, value: Any?) {
        if (settings.applyRegistry(id, value)) applied(id, value)
        revision++
    }

    /** [id] changed outside the served rows (the Automatic bitrate switch): that value stands, and the page is read again. */
    fun changed(page: String, id: String) { lane(page).pending.remove(id); refused -= id; revision++; load(page) }
}

/**
 * The Settings pages route's refusals (host/src/host_daemon/settings_pages.rs) that are about the value or its section.
 * Any other refusal (an older host, not paired, a body it cannot read) is the host's trouble: it is no host for the
 * page, and this device's own value is never lost to it.
 */
private val VALUE_CODES = setOf("owner-only", "page-stale", "item-unknown", "value-invalid")

private fun answersPages(reply: PanelReply): Boolean {
    val json = runCatching { JSONObject(reply.text) }.getOrNull() ?: return false
    return if (reply.status == 200) pageOf(reply.text) != null else json.pageString("error") in VALUE_CODES
}

/** The page of a served [reply]; null when it is broken (a missing or null section or item) or has no row to draw. */
private fun pageOf(reply: String): Page? = runCatching {
    val page = JSONObject(reply).getJSONObject("page")
    val sections = page.getJSONArray("sections")
    for (i in 0 until sections.length()) sections.getJSONObject(i).getJSONArray("items").let { for (j in 0 until it.length()) it.getJSONObject(j) }
    parsePage(page).takeIf { p -> p.sections.any { it.items.isNotEmpty() } }
}.getOrNull()

/** The served reply's page with every item this device keeps showing [values] (registry form), in place of the served ones. */
internal fun withValues(reply: String, values: Map<String, Any?>): Page? = runCatching {
    val page = JSONObject(reply).getJSONObject("page")
    val sections = page.optJSONArray("sections")
    if (sections != null) for (i in 0 until sections.length()) {
        val items = sections.getJSONObject(i).optJSONArray("items") ?: continue
        for (j in 0 until items.length()) {
            val item = items.getJSONObject(j)
            val id = item.optString("id")
            if (id in values) item.put("value", values[id] ?: JSONObject.NULL)
        }
    }
    parsePage(page)
}.getOrNull()

/** [page]'s description in a bundled `assets/settings/<form>.json` (`{vocabulary, pages: [{id, title, page}]}`), or null. */
fun bundledPage(bundle: String?, page: String): String? = runCatching {
    val pages = JSONObject(bundle ?: return null).getJSONArray("pages")
    (0 until pages.length()).map { pages.getJSONObject(it) }.firstOrNull { it.optString("id") == page }?.getJSONObject("page")?.toString()
}.getOrNull()
