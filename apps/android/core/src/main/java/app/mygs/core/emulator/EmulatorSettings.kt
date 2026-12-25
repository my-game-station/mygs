package app.mygs.core.emulator

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import org.json.JSONObject
import app.mygs.core.panel.*
import app.mygs.core.library.Game
import app.mygs.core.library.Title

/** Metadata from the paired host's extension list. Page content comes from the selected extension. */
data class ExtensionEntry(val id: String, val name: String, val version: String, val status: String, val badge: String = "")

fun parseExtensions(body: String): List<ExtensionEntry> {
    val list = JSONObject(body).optJSONArray("extensions") ?: return emptyList()
    return (0 until minOf(list.length(), 64)).mapNotNull { index ->
        val entry = list.optJSONObject(index) ?: return@mapNotNull null
        val id = entry.optString("id")
        if (id.isEmpty() || id.length > 32 || id.first() == '-' ||
            id.any { it !in 'a'..'z' && it !in '0'..'9' && it != '-' }
        ) return@mapNotNull null
        val status = when {
            entry.optBoolean("disabled") -> "Off"
            entry.optString("status") == "ready" -> "Ready"
            else -> "Not working"
        }
        ExtensionEntry(id, entry.optString("name", id), entry.optString("version"), status,
            entry.optString("badge").takeIf { k -> k.length == 16 && k.all { it in '0'..'9' || it in 'a'..'f' } }.orEmpty())
    }
}

fun extensionRow(host: String, id: String) = "extensions:$host:$id"

/** Whether a reload will drop the focused extension row. */
fun extensionRowGone(key: String?, lists: Map<String, List<ExtensionEntry>>) =
    key?.startsWith("extensions:") == true && lists.none { (host, list) ->
        list.any { key == extensionRow(host, it.id) }
    }

fun extensionItemLock(item: PageItem, online: Boolean): String? = when {
    !online -> "The host is offline"
    item.isPairedPageValue() && item.scope != "device" -> "Read only"
    else -> null
}

class ExtensionPane(
    private val call: PageFeature,
    private val submit: (() -> Unit) -> Unit,
    private val post: (() -> Unit) -> Unit,
    private val refused: () -> Unit,
    private val later: (Long, () -> Unit) -> Unit,
) {

    data class Open(val target: PageTarget, val extension: ExtensionEntry)

    private val data = GamePanelData(call, submit, post, refused, {})
    private var loadTurn = 0
    private var showTurn = 0
    private var pending: PageTarget? = null
    private var status by mutableStateOf<String?>(null)
    var lists by mutableStateOf<Map<String, List<ExtensionEntry>>>(emptyMap())
        private set
    var loaded by mutableStateOf(false)
        private set
    var open by mutableStateOf<Open?>(null)
        private set
    val note get() = status ?: data.note
    val page get() = open?.let { data.pageFor(it.target) }

    fun load(hosts: List<String>, before: (Map<String, List<ExtensionEntry>>) -> Unit = {}) {
        val turn = ++loadTurn
        if (pending?.hostId?.let { it !in hosts } == true) close()
        open?.let { data.load(it.target, it.target.hostId in hosts) }
        submit {
            val got = hosts.mapNotNull { host ->
                call(host, "GET", "/mygs/v1/extensions", null, null)?.takeIf { it.status == 200 }?.let {
                    runCatching { host to parseExtensions(it.text) }.getOrNull()
                }
            }.toMap()
            post {
                if (turn != loadTurn) return@post
                before(got)
                lists = got
                loaded = true
            }
        }
    }

    fun close() {
        showTurn++
        pending = null
        open = null
        status = null
        data.close()
    }

    fun show(host: String, extension: ExtensionEntry, done: () -> Unit) {
        val target = PageTarget.extension(host, extension.id)
        val turn = ++showTurn
        pending = target
        status = "Reading the settings"
        data.load(target, online = true) { accepted ->
            if (turn != showTurn) return@load
            pending = null
            if (accepted) {
                open = Open(target, extension)
                status = null
                done()
            } else {
                status = "Settings not available now"
                refused()
            }
        }
    }

    fun change(target: PageTarget, section: PageSection, item: PageItem, value: Any?) {
        if (open?.target != target) return
        val debounce: ((() -> Unit) -> Unit)? =
            if (item.kind == "slider") ({ send -> later(350L, send) }) else null
        data.edit(target, section.id, item.id, value, debounce)
    }

    /** The open page's panel: its rows and a `launch` button; no other button runs from a paired device. */
    fun panelSections(): List<PageSection> = page?.sectionsFor("panel").orEmpty().mapNotNull { section ->
        val items = section.items.filter { it.kind != "button" || it.raw.optBoolean("launch") }
        section.copy(items = items).takeIf { items.isNotEmpty() }
    }

    /** A launch button starts the page's launcher on its host like a game tile, with the button as its action. */
    fun press(section: PageSection, item: PageItem, play: (Title, Game, String) -> Unit) {
        val open = open ?: return
        data.press(open.target, section.id, item.id) { action ->
            val id = data.pageFor(open.target)?.launcherGame ?: return@press
            val game = Game(open.target.hostId, id, open.extension.name, "launcher:${open.target.hostId}:$id",
                installed = true, ready = true, running = false, source = open.extension.id, hasLogo = false)
            play(Title(game.titleKey, game.name, listOf(game)), game, action)
        }
    }

}
