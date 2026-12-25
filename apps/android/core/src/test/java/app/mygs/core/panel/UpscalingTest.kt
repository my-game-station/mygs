package app.mygs.core.panel

import org.junit.Assert.assertEquals
import org.junit.Test

class UpscalingTest {
    private val astroport = parsePage("""{"revision":"1","sections":[],"standard":{
        "perf.upscaling":{"level":"honoured","default":false},
        "perf.upscaler":{"level":"honoured","values":["dlss"],"method":"dlss"},
        "perf.render_scale":{"level":"honoured","values":[50,63,87],"choices":[
            {"value":50,"label":"Performance"},{"value":63,"label":"Balanced"},{"value":87,"label":"Quality"}],"default":63}
    }}""").standard

    @Test fun renderQualityLabelsCarryThePercentAndTheRenderSize() {
        assertEquals(
            listOf("Performance · 50% (1920x1080)", "Balanced · 63% (2420x1360)", "Quality · 87% (3340x1880)"),
            listOf(50L to "Performance", 63L to "Balanced", 87L to "Quality").map { (p, n) -> renderQualityLabel(p, n, "3840x2160") },
        )
        assertEquals("67% (1286x724)", renderQualityLabel(67, null, "1920x1080"))
        assertEquals("Quality · 67%", renderQualityLabel(67, "Quality", null))
    }

    @Test fun renderQualityLabelsSnapToTheSourceRenderSizes() {
        val sizes = listOf("1920x1080", "2432x1368", "3328x1872")
        fun labels(resolution: String) = listOf(50L to "Performance", 63L to "Balanced", 87L to "Quality").map { (p, n) -> renderQualityLabel(p, n, resolution, sizes) }
        assertEquals(listOf("Performance · 50% (1920x1080)", "Balanced · 63% (2432x1368)", "Quality · 87% (3328x1872)"), labels("3840x2160"))
        assertEquals(listOf("Performance · 50% (1920x1080)", "Balanced · 63% (1920x1080)", "Quality · 87% (2432x1368)"), labels("2560x1440"))
        assertEquals("50% (1100x1100)", renderQualityLabel(50, null, "1000x2000", listOf("900x900", "1100x1100")))
        assertEquals("Quality · 67%", renderQualityLabel(67, "Quality", null, sizes))
        val page = parsePage("""{"standard":{"perf.render_scale":{"level":"honoured","render_sizes":["1920x1080","2432x1368"]}}}""")
        assertEquals(listOf("1920x1080", "2432x1368"), page.standard.getValue("perf.render_scale").renderSizes)
    }

    @Test fun valuesFollowTheSwitchTheOldChoiceAndTheMiddleStep() {
        fun values(vararg held: Pair<String, Any?>) = upscalingValues(astroport) { mapOf(*held)[it] }
        val off = mapOf("perf.upscaling" to false, "perf.upscaler" to "none", "perf.render_scale" to 100L)
        fun on(step: Long) = mapOf("perf.upscaling" to true, "perf.upscaler" to "dlss", "perf.render_scale" to step)
        assertEquals(off, values())
        assertEquals(on(63), values("perf.upscaling" to true))
        assertEquals(on(63), values("perf.upscaling" to true, "perf.render_scale" to 70L))
        assertEquals(on(63), values("perf.upscaling" to true, "perf.render_scale" to 100L))
        assertEquals(on(87), values("perf.upscaler" to "fsr", "perf.render_scale" to 87L))
        assertEquals(off, values("perf.upscaling" to false, "perf.upscaler" to "dlss"))
        val noDefault = astroport + ("perf.render_scale" to astroport.getValue("perf.render_scale").copy(default = null))
        assertEquals(63L, upscalingValues(noDefault) { if (it == "perf.upscaling") true else null }["perf.render_scale"])
    }

    @Test fun rowsHideWhileOffAndLabelStepsFromResolution() {
        assertEquals(listOf("perf.upscaling"), upscalingRows(astroport, { null }, "3840x2160").map { it.key })
        val rows = upscalingRows(astroport, { if (it == "perf.upscaling") true else null }, "3840x2160")
        assertEquals(listOf("Upscaling", "Upscaler", "Render quality"), rows.map { it.label })
        assertEquals(listOf("On", "DLSS", "Balanced · 63% (2420x1360)"), rows.map { it.valueLabel })
        assertEquals("Quality · 87% (3340x1880)", rows[2].choices.last().label)
        // KytyPS5 declares no upscaler: no rows.
        assertEquals(emptyList<UpscalingRow>(), upscalingRows(emptyMap(), { true }, "3840x2160"))
    }
}
