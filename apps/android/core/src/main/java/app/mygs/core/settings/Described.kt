package app.mygs.core.settings

import android.content.SharedPreferences
import app.mygs.core.panel.Page
import app.mygs.core.panel.PageItem
import app.mygs.core.panel.PageSection
import app.mygs.core.panel.isVisible
import app.mygs.core.panel.pageObjects
import app.mygs.core.panel.pageOptions
import app.mygs.core.panel.pageString
import app.mygs.core.panel.parsePage
import org.json.JSONObject

// A Settings page the host serves (host-described UI stage 1) as the shared rows the TV and the phone draw their own way.
// The app shows the description's values and sends what was chosen; the host checks every write.

/** One change to send: the item's section and its revision, and an offered value (a choice's, a stop, a switch, typed text). */
data class DescribedWrite(val section: String, val revision: String, val id: String, val value: Any?)

/** What a write's reply means: [Updated] carries the page again and where the value is kept ("host" or "device"). */
sealed interface DescribedReply {
    data class Updated(val page: Page, val store: String?, val value: Any?) : DescribedReply
    /** The section changed since it was read: read the page again. */
    data object Stale : DescribedReply
    data class Refused(val code: String?) : DescribedReply
}

fun describedReply(status: Int, body: String): DescribedReply {
    val json = runCatching { JSONObject(body) }.getOrNull()
    val code = json?.pageString("error")
    if (code == "page-stale") return DescribedReply.Stale
    val page = json?.optJSONObject("page")?.takeIf { status == 200 }?.let { runCatching { parsePage(it) }.getOrNull() }
        ?: return DescribedReply.Refused(code)
    return DescribedReply.Updated(page, json.pageString("store"), json.opt("value").takeUnless { it == JSONObject.NULL })
}

/** One group per section, rows and Advanced rows as the description places them; hidden rows are left out. */
fun describedGroups(page: Page, host: String, write: (DescribedWrite) -> Unit): List<RowGroup> {
    val values = page.sections.flatMap { it.items }.associate { it.id to it.value }
    return page.sections.map { section ->
        val shown = section.items.filter { it.isVisible(values) }
        val (advanced, rows) = shown.partition { it.raw.optBoolean("advanced") }
        RowGroup(section.id, section.title.orEmpty(), GroupIcon.Section(section.icon ?: section.id),
            rows.map { describedRow(section, it, host, write) }, advanced.map { describedRow(section, it, host, write) })
    }
}

/** The information column: the served facts, then the default, a slider's range and when a change applies, as the app's own rows say them. */
private fun info(item: PageItem) = SettingInfo(item.label, item.help.orEmpty(),
    item.raw.pageObjects("facts").map { it.optString("label") to it.optString("value") } +
        listOfNotNull(defaultText(item)?.let { "Default" to it }, rangeText(item)?.let { "Range" to it }, when (item.restart) {
            "live" -> "Takes effect" to "Now"
            "next_launch" -> NEXT_LAUNCH
            "reconnect" -> NEXT_STREAM
            // shortcut: "restart" is only on host settings, which a phone or TV sees locked; word it when a device row has it.
            else -> null
        }))

/** The item's default as its row shows it; null for none, or one the row cannot show (Automatic bitrate's 0). */
private fun defaultText(item: PageItem): String? {
    val default = item.raw.opt("default").takeUnless { it == JSONObject.NULL } ?: return null
    return when (item.kind) {
        "switch" -> if (default == true) "On" else "Off"
        "choice" -> item.pageOptions().firstOrNull { "${it.value}" == "$default" }?.label
        "slider" -> (default as? Number)?.toInt()?.takeIf { it in item.raw.optInt("min")..item.raw.optInt("max") }?.let { sliderText(item, it) }
        else -> null
    }
}

private fun rangeText(item: PageItem) = if (item.kind != "slider") null else "${item.raw.optInt("min")} to ${sliderText(item, item.raw.optInt("max"))}"

private fun sliderText(item: PageItem, value: Int) =
    item.raw.pageObjects("stops").firstOrNull { it.optInt("value") == value }?.pageString("label")
        ?: when (val unit = item.raw.pageString("unit")) { null -> "$value"; "%" -> "$value%"; else -> "$value $unit" }

/** A stored value the page does not list, in the words its choices use: a size is "2400 × 1080". */
private fun unlistedText(value: Any?) = "$value".replace(Regex("^(\\d+)x(\\d+)$"), "$1 × $2")

private fun describedRow(section: PageSection, item: PageItem, host: String, write: (DescribedWrite) -> Unit): RowSpec {
    val info = info(item)
    fun send(value: Any?) = write(DescribedWrite(section.id, section.revision, item.id, value))
    fun locked(line: String) = RowSpec.Locked(item.id, info, line)
    if (item.locked != null || item.kind in HOST_KINDS) return locked("Do this on $host")
    item.disabledReason?.let { return locked(it) }
    val current = item.value ?: item.raw.opt("default").takeUnless { it == JSONObject.NULL }
    return when (item.kind) {
        "switch" -> RowSpec.Toggle(item.id, info, current == true) { send(it) }
        "choice" -> {
            val options = item.pageOptions()
            // A number or switch choice is served as its JSON text ("60", "false"): the value is matched the same way.
            val shown = if (options.all { it.value is String } && current != null && current !is String) "$current" else current
            // A choice only the host may take is not offered; showing it as the value reads "On <host>".
            if (options.any { it.locked && it.value == shown }) return locked("On $host")
            val offered = options.filterNot { it.locked }.map { Choice(it.value, it.label ?: "${it.value}") }
            RowSpec.Pick(item.id, info, offered, shown) { send(it) }.also { row ->
                if (shown != null && offered.none { it.value == shown }) row.unlisted = unlistedText(shown)
            }
        }
        "slider" -> {
            val stops = item.raw.pageObjects("stops")
            val range = SliderRange(item.raw.optInt("min"), item.raw.optInt("max"), item.raw.optInt("step", 1).coerceAtLeast(1),
                stops.map { it.optInt("value") }.takeIf { it.isNotEmpty() })
            RowSpec.Slider(item.id, info, (current as? Number)?.toInt() ?: range.min, range, { send(it) }) { sliderText(item, it) }
        }
        // shortcut: Entry draws a number keyboard, fine while every Android text row is a number; give Entry a keyboard type when a text row comes.
        "number", "text" -> {
            val shown = current?.toString().orEmpty()
            RowSpec.Entry(item.id, info, shown, listOf(item.label to shown), { draft ->
                val typed = draft.firstOrNull().orEmpty().trim()
                // The host checks the bounds; a number row only sends a whole number.
                val value: Any? = if (item.kind == "number") typed.toLongOrNull() ?: return@Entry 0 to "Enter a number" else typed
                send(value)
                null
            })
        }
        "info" -> RowSpec.Link(item.id, info, item.raw.pageString("text") ?: current?.toString().orEmpty())
        else -> locked("Open on $host")
    }
}

/** Kinds a phone or TV never edits: served locked, and drawn locked if one arrives anyway. */
private val HOST_KINDS = setOf("path", "list", "secret")

/** The last served Settings reply per form, page and language, drawn while no host answers. */
class DescribedCache(private val prefs: SharedPreferences) {
    fun save(key: String, body: String) = prefs.edit().putString("described:$key", body).apply()
    fun load(key: String): String? = prefs.getString("described:$key", null)
}
