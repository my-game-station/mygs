package app.mygs.receiver.tv

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.ColorMatrix
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import app.mygs.core.art.ArtKind
import app.mygs.core.library.*
import app.mygs.ui.SourceMark
import app.mygs.ui.rememberArt
import app.mygs.ui.rememberBadge
import app.mygs.ui.ProgressLine
import app.mygs.ui.Spinner
import app.mygs.ui.R

/** Every card is one height, finished ones too; the cover is a flush 2:3 panel on the left (the desktop's JobRow). */
private val CARD_H = 120.dp
private val CARD_PAD = 20.dp

/**
 * One job as the desktop's Downloads card: cover, title with its store (and the device it runs on when there are
 * several), then a progress bar and state, size, speed and time left; or, finished, how it ended and when. The buttons
 * sit on the right. A card with no button takes focus itself, so the list still scrolls to it.
 */
@Composable
internal fun DownloadCard(
    app: TvApp, row: JobRow, game: Game?, device: String?, offline: Boolean, buttons: List<CardButton>,
    now: () -> Long, first: Boolean, busy: String?, firstControl: FocusRequester, modifier: Modifier, act: (CardButton) -> Unit,
) {
    val job = row.job
    val finished = job.isFinished()
    val focusable = Modifier.remembered("downloads", row.focusKey, first = first).focusRequester(firstControl)
    val card = if (buttons.isEmpty()) focusable.tvFocus(null, radius = Tv.CardRadius, grow = TvControls.rowGrow, kind = FocusLook.ROW)
        else Modifier
    Row(
        modifier.then(card).fillMaxWidth().height(CARD_H).clip(RoundedCornerShape(Tv.CardRadius)).background(Tv.Surface),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        JobCover(app, job, game, Modifier.fillMaxHeight().aspectRatio(2f / 3f))
        Column(Modifier.weight(1f).padding(horizontal = CARD_PAD), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                // A job the host sent without a title is named by its library game.
                Txt(job.displayTitle?.let { row.title } ?: game?.name ?: row.title, Tv.ScreenTitle, Modifier.weight(1f, fill = false))
                // The job's own store names it: a game found only by title on another host can be another store's copy.
                val source = job.store.ifBlank { game?.source.orEmpty() }
                if (source.isNotBlank() && job.kind !in TOOL_KINDS) Row(
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp),
                ) {
                    // The game page tag's mark: an extension's own badge once fetched, else the store's mark.
                    val badge = game?.takeIf { storeKey(it.source) == storeKey(source) }?.let { rememberBadge(app.art, it, 48, app.ui.post) }
                    SourceMark(source, Modifier.size(16.dp), badge)
                    Txt(sourceName(source), Tv.Caption)
                }
                // The device the job runs on: only when there are several, or this one is out of reach.
                if (device != null || offline) Txt(listOfNotNull(device, "Offline".takeIf { offline }).joinToString(" · "), Tv.Caption)
            }
            if (finished) FinishedLine(row, now) else Progress(row, offline)
        }
        if (buttons.isNotEmpty()) Row(Modifier.padding(end = CARD_PAD), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            buttons.forEachIndexed { i, b ->
                TvButton(b.label, { act(b) }, if (i == 0) focusable else Modifier.remembered("downloads", "${row.focusKey}:${b.action}"), glyph = b.glyph, busy = busy == b.action)
            }
        }
    }
}
private val TOOL_KINDS = setOf("tool_install", "extension-install")

/** The bar, then one line under it: state and percent on the left, size in the middle, speed and time left on the right. */
@Composable
private fun Progress(row: JobRow, offline: Boolean) {
    val job = row.job
    val fraction = row.fraction
    val running = job.state == "running" && !offline
    // The bar glides between the screen's 2 s reads and never runs ahead of the real value.
    ProgressLine(fraction, running, Tv.Accent, Tv.Line, Modifier.height(4.dp).clip(RoundedCornerShape(2.dp)), JOBS_READ_MS.toInt())
    val step = job.jobStep()
    val stats = Tv.Row.copy(color = Tv.Muted)
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
        val attention = job.state == "needs_owner"
        Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            // A step shows with a spinner and no percent text.
            if (step != null) Spinner(16.dp, Tv.Foreground)
            Txt(row.word, Tv.Row.copy(color = if (attention) Tv.Danger else Tv.Foreground), Modifier.weight(1f, fill = false))
            if (step == null && fraction != null && job.state != "queued") Txt("${Math.round(fraction * 100)}%", stats.copy(fontWeight = FontWeight.SemiBold))
        }
        Txt(row.detail.orEmpty(), stats)
        val rate = listOf(speedText(job.rate), etaText(job.eta)).takeIf { running }.orEmpty().filter { it.isNotEmpty() }
        Txt(rate.joinToString("   "), stats, Modifier.weight(1f).alpha(if (rate.isEmpty()) 0f else 1f))
    }
}

/** How the job ended (green done, red failed, grey cancelled), its detail and when. */
@Composable
private fun FinishedLine(row: JobRow, now: () -> Long) {
    // Read on every round, drawn again only when the words change.
    val ago by remember(row.job.updated, now) { derivedStateOf { agoText(row.job.updated, now()) } }
    val parts = finishedParts(row)
    val ink = when (parts.outcome) { Outcome.DONE -> Tv.Ok; Outcome.FAILED -> Tv.Danger; Outcome.CANCELLED -> Tv.Muted }
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Txt(parts.word, Tv.Caption.copy(color = ink, fontWeight = FontWeight.Bold),
            Modifier.clip(RoundedCornerShape(50)).background(if (parts.outcome == Outcome.CANCELLED) Tv.Raised else ink.copy(alpha = 0.14f))
                .padding(horizontal = 10.dp, vertical = 3.dp))
        val muted = Tv.Row.copy(color = Tv.Muted)
        if (parts.detail.isNotEmpty()) Txt(parts.detail, muted, Modifier.weight(1f, fill = false))
        Txt("·", muted)
        Txt(ago, muted)
    }
}

/** The game's cover, a tool's drawn cover, or an icon on the desktop's dark panel. A cancelled job's cover is grey. */
@Composable
private fun JobCover(app: TvApp, job: GameJob, game: Game?, modifier: Modifier) {
    val px = with(LocalDensity.current) { (CARD_H * 2f / 3f).roundToPx() }
    val cover = rememberArt(app.art, game, ArtKind.COVER, px, app.ui.post)
    val tool = toolArt(job)
    val grey = job.state == "cancelled"
    Box(modifier.alpha(if (grey) 0.6f else 1f).background(Brush.linearGradient(listOf(Color(0xFF273447), Color(0xFF18232F)))),
        contentAlignment = Alignment.Center) {
        when {
            cover != null -> Image(cover, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop,
                colorFilter = if (grey) ColorFilter.colorMatrix(ColorMatrix().apply { setToSaturation(0f) }) else null)
            tool != null -> ToolCover(tool, Modifier.fillMaxSize())
            job.kind == "tool_install" -> Image(painterResource(R.drawable.ic_wrench), null, Modifier.size(24.dp),
                colorFilter = ColorFilter.tint(Tv.Muted))
            job.kind == "extension-install" -> EmulatorLogo(installedExtension(job), 32.dp)
            else -> GlyphIcon(Glyph.DOWNLOAD, 28.dp, Tv.Muted)
        }
    }
}

/** The desktop's tool covers (apps/desktop-native/assets/tools/{umu,proton,runtime}.svg), drawn on their 96 x 144 grid. */
@Composable
private fun ToolCover(tool: ToolArt, modifier: Modifier) = Canvas(modifier) {
    val s = size.width / 96f
    fun o(x: Float, y: Float) = Offset(x * s, y * s)
    val (top, bottom) = when (tool) {
        ToolArt.UMU -> Color(0xFF3B2A6B) to Color(0xFF151028)
        ToolArt.PROTON -> Color(0xFF1F4A78) to Color(0xFF0B1A2C)
        ToolArt.RUNTIME -> Color(0xFF0F5A56) to Color(0xFF08201F)
    }
    drawRect(Brush.linearGradient(listOf(top, bottom), Offset.Zero, Offset(size.width, size.height)))
    val stroke = Stroke(2.4f * s, join = StrokeJoin.Round)
    when (tool) {
        ToolArt.UMU -> {
            for (angle in listOf(0f, 60f, 120f)) rotate(angle, o(48f, 72f)) {
                drawOval(Color(0xFFC9B8FF), o(18f, 61f), Size(60 * s, 22 * s), style = stroke)
            }
            drawCircle(Color(0xFFEFE9FF), 5.5f * s, o(48f, 72f))
        }
        ToolArt.PROTON -> {
            drawPath(Path().apply { moveTo(48 * s, 46 * s); lineTo(74 * s, 58 * s); lineTo(48 * s, 70 * s); lineTo(22 * s, 58 * s); close() },
                Color(0xFFE6F3FF).copy(alpha = 0.92f))
            for (y in listOf(72f, 86f)) drawPath(Path().apply { moveTo(22 * s, y * s); lineTo(48 * s, (y + 12) * s); lineTo(74 * s, y * s) },
                Color(0xFF9FD0FF), style = stroke)
        }
        ToolArt.RUNTIME -> {
            drawPath(Path().apply {
                moveTo(48 * s, 42 * s); lineTo(74 * s, 57 * s); lineTo(74 * s, 87 * s); lineTo(48 * s, 102 * s); lineTo(22 * s, 87 * s); lineTo(22 * s, 57 * s); close()
            }, Color(0xFF8FF0E2), style = stroke)
            drawPath(Path().apply { moveTo(42 * s, 60 * s); lineTo(42 * s, 84 * s); lineTo(61 * s, 72 * s); close() }, Color(0xFFE3FFFB))
        }
    }
}
