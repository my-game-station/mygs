package app.mygs.core.panel

import org.json.JSONArray
import org.json.JSONObject

data class Page(
    val revision: String,
    val source: PageSource?,
    val game: String?,
    val sections: List<PageSection>,
    val standard: Map<String, PageSupport>,
    /** An extension page with a panel `launch` button: the launcher's game id, started like a game. */
    val launcherGame: String? = null,
)

data class PageSource(val kind: String, val id: String, val name: String, val roles: List<String>)

data class PageSection(
    val id: String,
    val surface: String,
    val tab: String?,
    val title: String?,
    val icon: String?,
    val revision: String,
    val items: List<PageItem>,
)

/** One item; [kind] is the JSON kind word, [raw] the item's JSON for kind keys. */
data class PageItem(
    val id: String,
    val kind: String,
    val label: String,
    val help: String?,
    val icon: String?,
    val disabledReason: String?,
    val scope: String?,
    val restart: String?,
    val value: Any?,
    val from: String?,
    val remote: Boolean,
    val jobId: String?,
    val raw: JSONObject,
    /** Who may change it: "anywhere", "remote_switch" or "host" (an unknown word reads as "host"); null before vocabulary 2. */
    val reach: String? = raw.pageString("reach")?.let { if (it in pageReaches) it else "host" },
    /** Served locked for this viewer: the host's name. The row shows no value. */
    val locked: String? = raw.pageString("locked"),
    val values: List<PageRowValue> = if (kind == "rows") raw.keyedEntries("rows", ::pageRowValue) else emptyList(),
    val cards: List<PageCard> = if (kind == "cards") raw.keyedEntries("cards", ::pageCard) else emptyList(),
)

data class PageRowValue(val key: String, val label: String, val value: String)
data class PageCard(val key: String, val label: String, val unlocked: Boolean, val image: String?,
                    val detail: String, val description: String?)

private fun <T> JSONObject.keyedEntries(field: String, entry: (String, JSONObject) -> T): List<T> {
    val seen = mutableMapOf<String, Int>()
    return pageObjects(field).mapIndexed { index, raw ->
        val key = raw.pageString("id")?.let { id ->
            val count = seen.getOrDefault(id, 0)
            seen[id] = count + 1
            "id:$count:$id"
        } ?: "index:$index"
        entry(key, raw)
    }
}

private fun pageRowValue(key: String, raw: JSONObject) =
    PageRowValue(key, raw.optString("label"), raw.optString("value"))

fun JSONObject.visiblePageCardImage(): String? =
    pageString("image").takeUnless { optBoolean("hidden") && !optBoolean("unlocked") }

private fun pageCard(key: String, raw: JSONObject): PageCard {
    val unlocked = raw.optBoolean("unlocked")
    val hidden = !unlocked && raw.optBoolean("hidden")
    val tier = raw.pageString("tier").takeUnless { hidden }?.replaceFirstChar { it.uppercase() }
    val percent = raw.optDouble("percent").takeIf { it in 0.0..100.0 }
    val state = if (unlocked) raw.pageString("unlocked_at")?.substringBefore('T')
        else percent?.let { "Locked · ${Math.round(it)}%" } ?: "Locked"
    return PageCard(key, if (hidden) "Hidden card" else raw.optString("label"), unlocked, raw.visiblePageCardImage(),
        listOfNotNull(tier, state).joinToString(" · "), raw.pageString("description").takeUnless { hidden })
}

data class PageSupport(
    val level: String,
    val live: String,
    val applier: String,
    val values: List<Any?>,
    val min: Long?,
    val max: Long?,
    val method: String?,
    /** `perf.upscaler` and `perf.render_scale`: the announced choices (sheet 2.8). */
    val choices: List<PageChoice> = emptyList(),
    /** The upscaling rows and Low latency: the value used when nothing is stored. */
    val default: Any? = null,
    /** `perf.render_scale`: the sizes the source really renders at (`WxH`), ascending by height. */
    val renderSizes: List<String> = emptyList(),
)

/** One announced choice; a null [label] is the registry's (upscaler) or none (step). */
data class PageChoice(val value: Any?, val label: String?, val locked: Boolean = false)

private val pageReaches = setOf("anywhere", "remote_switch", "host")

/** A served item's offered choices ([PageChoice.locked] ones are the host's alone). */
fun PageItem.pageOptions(): List<PageChoice> =
    raw.pageObjects("options").map { PageChoice(decodePageValue(it.opt("value")), it.pageString("label"), it.optBoolean("locked")) }

fun parsePage(body: String): Page = parsePage(JSONObject(body))

fun parsePage(json: JSONObject): Page {
    val source = json.optJSONObject("source")?.let {
        PageSource(
            it.getString("kind"), it.getString("id"), it.getString("name"),
            (decodePageValue(it.optJSONArray("roles")) as? List<*>)?.filterIsInstance<String>().orEmpty(),
        )
    }
    val sections = json.pageObjects("sections").map { section ->
        PageSection(
            section.getString("id"), section.getString("surface"), section.pageString("tab"),
            section.pageString("title"), section.pageString("icon"), section.optString("revision"),
            section.pageObjects("items").map { item ->
                PageItem(
                    item.getString("id"), item.getString("kind"), item.getString("label"),
                    item.pageString("help"), item.pageString("icon"), item.pageString("disabled_reason"),
                    item.pageString("scope"), item.pageString("restart"), decodePageValue(item.opt("value")),
                    item.pageString("from"), item.opt("remote") == true, item.pageString("job_id"), item,
                )
            },
        )
    }
    val standard = json.optJSONObject("standard")?.let { map ->
        map.keys().asSequence().mapNotNull { key ->
            val support = map.optJSONObject(key) ?: return@mapNotNull null
            key to PageSupport(
                support.getString("level"), support.optString("live", "next_launch"),
                support.optString("applier", "source"),
                (decodePageValue(support.optJSONArray("values")) as? List<*>).orEmpty(),
                support.pageLong("min"), support.pageLong("max"), support.pageString("method"),
                support.pageObjects("choices").map { PageChoice(decodePageValue(it.opt("value")), it.pageString("label")) },
                decodePageValue(support.opt("default")),
                (decodePageValue(support.optJSONArray("render_sizes")) as? List<*>).orEmpty().filterIsInstance<String>(),
            )
        }.toMap()
    }.orEmpty()
    return Page(json.optString("revision"), source, json.pageString("game"), sections, standard, json.pageString("launcher_game"))
}

fun JSONObject.pageString(key: String): String? = opt(key) as? String

fun JSONObject.pageLong(key: String): Long? = decodePageValue(opt(key)) as? Long

fun JSONObject.pageObjects(key: String): List<JSONObject> {
    val array = optJSONArray(key) ?: return emptyList()
    return (0 until array.length()).mapNotNull { array.optJSONObject(it) }
}

fun decodePageValue(value: Any?): Any? = when {
    value == null || value === JSONObject.NULL -> null
    value is Int -> value.toLong()
    value is JSONArray -> List(value.length()) { decodePageValue(value.get(it)) }
    value is JSONObject -> value.keys().asSequence().associateWith { decodePageValue(value.get(it)) }
    else -> value
}

/** Convert a typed edit to JSON, including an intentional reset inside a changes object. */
fun encodePageValue(value: Any?): Any = when (value) {
    null -> JSONObject.NULL
    is List<*> -> JSONArray().apply { value.forEach { put(encodePageValue(it)) } }
    is Map<*, *> -> JSONObject().apply { value.forEach { (key, entry) -> put(key as String, encodePageValue(entry)) } }
    else -> value
}

private val pageValueKinds = setOf("switch", "choice", "multi", "slider", "number", "text", "colour", "range", "toggle_list")
private val pageContentKinds = setOf("info", "button", "rows", "cards", "progress")
private val pageWritableScopes = setOf("game_on_device", "device", "game")

fun PageItem.isPairedPageValue(): Boolean = kind in pageValueKinds

fun PageItem.canEditPageValue(): Boolean =
    isPairedPageValue() && scope in pageWritableScopes && disabledReason == null && jobId == null

fun Page.sectionsFor(surface: String): List<PageSection> {
    val values = sections.asSequence().flatMap { it.items.asSequence() }
        .filter { it.kind in pageValueKinds }.associate { it.id to it.value }
    return sections.filter { it.surface == surface }.mapNotNull { section ->
        val items = section.items.filter { item ->
            (item.isPairedPageValue() || item.kind in pageContentKinds) && item.isVisible(values)
        }.map { item ->
            if (surface == "overlay" && item.isPairedPageValue() && item.restart != "live") {
                item.copy(disabledReason = "Next start")
            } else {
                item
            }
        }
        section.copy(items = items).takeIf { items.isNotEmpty() }
    }
}

/** [values] by item id; `not` inverts the test (vocabulary 2). */
fun PageItem.isVisible(values: Map<String, Any?>): Boolean {
    val condition = raw.optJSONObject("visible_if") ?: return true
    val key = condition.pageString("key") ?: return false
    val equal = key in values && condition.has("equals") && values[key] == decodePageValue(condition.opt("equals"))
    return if (condition.optBoolean("not")) key in values && !equal else equal
}

fun PageItem.canPressPageButton(): Boolean =
    kind == "button" && remote && disabledReason == null

fun pageScopeWord(scope: String?, device: String): String? = when (scope) {
    "game_on_device" -> "This $device, this game"
    "device" -> "This $device"
    "game" -> "All devices"
    else -> null
}

fun pageRestartWord(restart: String?): String? = when (restart) {
    "live" -> null
    "reconnect" -> "Applies on reconnect"
    "restart" -> "Applies on restart"
    else -> "Next start"
}
