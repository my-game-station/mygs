package app.mygs.core.stream

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import org.json.JSONArray
import org.json.JSONObject
import app.mygs.core.panel.*

const val LIVE_APPLY = "session.settings.apply"

data class LiveOverlayFailure(val code: String, val layer: String?, val reason: String?) {
    val hint: String
        get() = when (code) {
            "live-refused" -> when (layer) {
                "source" -> "This game can change this setting at the next start"
                "device" -> "This TV cannot play that picture mode"
                "encoder" -> "The host encoder could not use that picture mode"
                "game" -> reason ?: "The game refused this change"
                else -> "The host refused this change"
            }
            "live-timeout" -> reason ?: "The game did not respond in time"
            "busy" -> "The host is busy. Try again"
            "not-playing" -> "The game is no longer streaming"
            "unsupported" -> "This host does not support live changes"
            else -> "The host could not apply this change"
        }
}

/** One pending transaction for one receiver generation, independent of the sheet's lifetime. */
class LiveOverlaySettings(val session: Long) {
    private var pendingKeys by mutableStateOf<Set<String>>(emptySet())
    private var failures by mutableStateOf<Map<String, LiveOverlayFailure>>(emptyMap())
    var confirmed by mutableStateOf<Map<String, Any?>>(emptyMap())
        private set
    var liveAvailable by mutableStateOf(true)
        private set
    var save: (Map<String, Any?>) -> Unit = {}

    fun pending(): Boolean = pendingKeys.isNotEmpty()

    fun begin(values: JSONObject): Boolean {
        if (pending() || !liveAvailable || values.length() !in 1..128) return false
        pendingKeys = values.keys().asSequence().toSet()
        failures = failures - pendingKeys
        return true
    }

    fun request(values: JSONObject, command: (String) -> Boolean): Boolean {
        if (!begin(values)) return false
        if (command(JSONObject().put("type", LIVE_APPLY).put("values", values).toString())) return true
        failures = failures + pendingKeys.associateWith { LiveOverlayFailure("busy", null, null) }
        pendingKeys = emptySet()
        return false
    }

    fun isPending(key: String): Boolean = key in pendingKeys

    fun seedPicture(facts: StreamFacts) {
        if (confirmed.containsKey("display.resolution")) return
        confirmed = confirmed + mapOf(
            "display.resolution" to "${facts.width}x${facts.height}",
            "display.fps" to facts.fps,
        )
    }

    fun receive(session: Long, json: JSONObject): Map<String, Any?> =
        reply(session, json).also { if (it.isNotEmpty()) save(it) }

    fun failureFor(key: String): LiveOverlayFailure? = failures[key]

    fun reply(session: Long, json: JSONObject): Map<String, Any?> {
        if (session != this.session || !pending() || json.optString("mygs_action") != LIVE_APPLY) return emptyMap()
        val keys = pendingKeys
        pendingKeys = emptySet()
        val settings = json.optJSONObject("settings")
        val applied = settings?.optJSONObject("applied")
        val values = settings?.optJSONObject("values")
        val refused = settings?.optJSONObject("refused")
        val error = json.optJSONObject("error")
        val ok = json.optBoolean("ok")
        val code = error?.pageString("code") ?: "action-failed"
        val layer = error?.pageString("layer")
        val hasRefusedKey = keys.any { refused?.has(it) == true }
        val committed = ok || (code == "live-refused" && layer == "game" && hasRefusedKey)
        val acknowledged = if (committed) buildMap {
            for (key in keys) {
                if (refused?.has(key) == true) continue
                // Follow the game and the current screen are saved as words; the size applied is the stream's, not the game's value.
                val word = key == RESOLUTION_KEY && values?.has(key) == true && parseResolution(values.optString(key)) == null
                val from = if (!word && applied?.has(key) == true) applied else values
                if (from?.has(key) == true) put(key, liveValue(from.opt(key)))
            }
        } else emptyMap()

        if (!ok) {
            if ((code == "live-refused" && layer == "source") || code == "unsupported") liveAvailable = false
            failures = failures + (keys - acknowledged.keys).associateWith { key ->
                val reason = refused?.pageString(key)?.takeIf { it.isNotBlank() }
                    ?: error?.pageString("message")?.takeIf { it.isNotBlank() }
                val hint = if (code == "live-timeout" && keys.any { applied?.has(it) == true || values?.has(it) == true })
                    "The game answered, but the change could not be confirmed" else reason
                LiveOverlayFailure(code, layer, hint)
            }
        }
        confirmed = confirmed + acknowledged
        return acknowledged
    }
}

private fun liveValue(value: Any?): Any? = when {
    value === JSONObject.NULL -> null
    value is Int -> value.toLong()
    value is JSONArray -> List(value.length()) { liveValue(value.opt(it)) }
    value is JSONObject -> value.keys().asSequence().associateWith { liveValue(value.opt(it)) }
    else -> value
}

fun parseResolution(value: String?): Pair<Int, Int>? {
    val (width, height) = value?.split('x', limit = 2)?.takeIf { it.size == 2 } ?: return null
    val w = width.toIntOrNull()?.takeIf { it in 64..8192 && it % 2 == 0 } ?: return null
    val h = height.toIntOrNull()?.takeIf { it in 64..8192 && it % 2 == 0 } ?: return null
    return (w to h).takeIf { value == "${w}x${h}" }
}

fun PageItem.isLiveOverlayValue()=restart=="live"&&jobId==null&&isPairedPageValue()

/** A source's own overlay item: changed live, else shown as it is and changed on the game's page for the next start. */
fun PageItem.overlayItemClass()=if(isLiveOverlayValue())Applies.NOW else Applies.RESTART
