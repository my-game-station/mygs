package app.mygs.core.stream

/** How the link reads; the phone and the TV show a brief notice for FAIR and POOR. */
enum class Quality { GOOD, FAIR, POOR }

/** The notice's words, null while the link is GOOD. */
val Quality.notice: String? get() = when (this) { Quality.GOOD -> null; Quality.FAIR -> "Weak connection"; Quality.POOR -> "Poor connection" }

/** Loss in percent and latency in ms; null is not measured, so nothing known is GOOD. */
fun quality(lossPct: Double?, latencyMs: Double?): Quality = when {
 (lossPct ?: 0.0) >= 2.0 || (latencyMs ?: 0.0) >= 80.0 -> Quality.POOR
 (lossPct ?: 0.0) >= 0.3 || (latencyMs ?: 0.0) >= 40.0 -> Quality.FAIR
 else -> Quality.GOOD
}

/**
 * The share of this second's frames the receiver dropped, in percent; null before a rate is measured. A second with
 * fewer than [MIN_DROPPED] drops counts as none: one frame of 50 is already 2%, and a single drop is not a bad link.
 * shortcut: the receiver reports no packet loss, so frame loss stands in; use packet loss once the native side reports it.
 */
fun lossPct(s: PerfSample?): Double? {
 val fps = s?.fps ?: return null
 val frames = fps + s.dropped
 return if (frames <= 0) null else if (s.dropped < MIN_DROPPED) 0.0 else s.dropped * 100.0 / frames
}
private const val MIN_DROPPED = 2

/**
 * What the chip shows, fed once per sample: a worse level shows at once, then stays at least [holdMs] and drops back
 * only after [better] better samples in a row, so the chip does not blink with each second.
 */
class QualityHold(private val holdMs: Long = 3000, private val better: Int = 3) {
 var shown = Quality.GOOD; private set
 private var since = 0L
 private var count = 0
 fun feed(q: Quality, nowMs: Long): Quality {
  when {
   q > shown -> { shown = q; since = nowMs; count = 0 }
   q < shown -> { count++; if (count >= better && nowMs - since >= holdMs) { shown = q; since = nowMs; count = 0 } }
   else -> count = 0
  }
  return shown
 }
}
