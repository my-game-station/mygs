package app.mygs.core.panel

import app.mygs.core.settings.Choice

/** The upscaling rows, shown together only when the source announces an upscaler. */
val UPSCALING_KEYS = listOf("perf.upscaling", "perf.upscaler", "perf.render_scale")

private val UPSCALER_LABELS = mapOf("dlss" to "DLSS", "fsr" to "FSR", "xess" to "XeSS")
/** The registry's fallback steps for a source that lists none; Native (100) is what Off means. */
private val FALLBACK_STEPS = listOf(33L to "Ultra performance", 50L to "Performance", 59L to "Balanced", 67L to "Quality", 77L to "Ultra quality")

private fun sizeOf(text: String?): List<Long>? =
    text?.split('x')?.takeIf { it.size == 2 }?.map { it.toLongOrNull() }?.takeIf { it.all { n -> n != null && n > 0 } }?.map { it!! }

/**
 * `Quality · 87% (3340x1880)`: the render size before upscaling, nearest even pixels, or the [renderSizes] entry whose
 * height is nearest (ties to the larger; sheet 2.8); no size when [resolution] is unknown.
 */
fun renderQualityLabel(percent: Long, name: String?, resolution: String?, renderSizes: List<String> = emptyList()): String {
    val (w, h) = sizeOf(resolution) ?: listOf(0L, 0L)
    fun scaled(n: Long) = (n * percent + 100) / 200 * 2
    // Compare in hundredths of a pixel: |100*h' - H*p| is the exact distance to H*p/100.
    val snapped = renderSizes.mapNotNull(::sizeOf).minWithOrNull(compareBy<List<Long>> { Math.abs(it[1] * 100 - h * percent) }.thenByDescending { it[1] })
    val text = when {
        w <= 0 -> "$percent%"
        snapped != null -> "$percent% (${snapped[0]}x${snapped[1]})"
        else -> "$percent% (${scaled(w)}x${scaled(h)})"
    }
    return if (name != null) "$name · $text" else text
}

/** The Upscaler or Render quality choices the source announces, labelled for the row. */
fun upscalingChoices(key: String, support: PageSupport, resolution: String?): List<Choice<Any?>> {
    val listed = support.choices.ifEmpty { support.values.map { PageChoice(it, null) } }
    return if (key == "perf.upscaler") {
        listed.ifEmpty { UPSCALER_LABELS.keys.map { PageChoice(it, null) } }
            .filter { it.value != "none" }
            .map { Choice(it.value, it.label ?: UPSCALER_LABELS[it.value] ?: it.value.toString()) }
    } else {
        listed.ifEmpty { FALLBACK_STEPS.map { (p, name) -> PageChoice(p, name) } }
            .mapNotNull { c -> (c.value as? Number)?.toLong()?.let { Choice<Any?>(it, renderQualityLabel(it, c.label, resolution, support.renderSizes)) } }
    }
}

/** Sheet 2.8 value rules; [held] is a stored value, null when no store holds one. */
fun upscalingValues(standard: Map<String, PageSupport>, held: (String) -> Any?): Map<String, Any?> {
    val off = mapOf("perf.upscaling" to false, "perf.upscaler" to "none", "perf.render_scale" to 100L)
    val upscaler = standard["perf.upscaler"] ?: return off
    val named = held("perf.upscaler")?.takeIf { it != "none" }
    val on = (held("perf.upscaling") as? Boolean) ?: (named != null || standard["perf.upscaling"]?.default == true)
    if (!on) return off
    val names = upscalingChoices("perf.upscaler", upscaler, null).map { it.value }
    val name = if (upscaler.level == "fixed") names.firstOrNull()
        else named?.takeIf { it in names } ?: upscaler.default?.takeIf { it in names } ?: names.firstOrNull()
    val scale = standard["perf.render_scale"]
    val steps = scale?.let { upscalingChoices("perf.render_scale", it, null).map { c -> c.value as Long } }.orEmpty()
    val stored = (held("perf.render_scale") as? Number)?.toLong()?.takeIf { it != 100L || 100L in steps }
    val wanted = stored ?: (scale?.default as? Number)?.toLong() ?: steps.getOrNull((steps.size - 1) / 2)
    // Not a step: the nearest lower one, else the smallest (an ordered key's clamp).
    val step = if (scale?.level == "fixed") steps.firstOrNull()
        else wanted?.let { w -> steps.filter { it <= w }.maxOrNull() ?: steps.minOrNull() }
    return mapOf("perf.upscaling" to true, "perf.upscaler" to name, "perf.render_scale" to step)
}

/** One upscaling row as TV and phone draw it: its value, that value's label and the choices. */
data class UpscalingRow(val key: String, val label: String, val value: Any?, val valueLabel: String, val choices: List<Choice<Any?>>, val support: PageSupport)

/**
 * The visible upscaling rows in order: none without an announced upscaler (KytyPS5), only Upscaling while it is off.
 * [resolution] is the Resolution row's playing size (`WxH`), for the render size in each Render quality label.
 */
fun upscalingRows(standard: Map<String, PageSupport>, held: (String) -> Any?, resolution: String?): List<UpscalingRow> {
    if (standard["perf.upscaler"]?.level.let { it == null || it == "unsupported" }) return emptyList()
    val values = upscalingValues(standard, held)
    val on = values["perf.upscaling"] == true
    return listOfNotNull(
        standard["perf.upscaling"]?.let { UpscalingRow("perf.upscaling", "Upscaling", on, if (on) "On" else "Off", listOf(Choice(false, "Off"), Choice(true, "On")), it) },
    ) + if (!on) emptyList() else listOf("perf.upscaler" to "Upscaler", "perf.render_scale" to "Render quality").mapNotNull { (key, label) ->
        val support = standard[key] ?: return@mapNotNull null
        val choices = upscalingChoices(key, support, resolution)
        val value = values[key]
        UpscalingRow(key, label, value, choices.firstOrNull { it.value == value }?.label ?: value?.toString().orEmpty(), choices, support)
    }
}
