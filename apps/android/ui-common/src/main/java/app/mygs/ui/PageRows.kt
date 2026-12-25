package app.mygs.ui

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.window.Dialog
import org.json.JSONObject
import app.mygs.core.library.GameJob
import app.mygs.core.library.Tone
import app.mygs.core.library.coverStatus
import app.mygs.core.panel.*
import app.mygs.core.settings.Choice
import app.mygs.core.settings.SliderRange

val LocalPageAssets = staticCompositionLocalOf<PageAssets?> { null }

data class PageAssets(val icon: (key: String) -> ImageBitmap?, val job: (jobId: String) -> GameJob?,
                      val cardIcon: @Composable (key: String) -> ImageBitmap? = { icon(it) })

fun PageItem.boundPageJob(job: (String) -> GameJob?): GameJob? =
    jobId?.takeIf { it.isNotEmpty() }?.let(job)

fun PageItem.dispatchPageButton(accepted: Boolean, onPress: () -> Unit) {
    if (canPressPageButton() && (raw.pageString("confirm") == null || accepted)) onPress()
}

fun JSONObject.pageCardImage(): String? =
    visiblePageCardImage()

@Composable
fun PageSectionHeading(section: PageSection) {
    val image = section.icon?.let { LocalPageAssets.current?.icon?.invoke(it) }
    Row(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (image != null) Image(image, null, Modifier.size(20.dp))
        section.title?.let { SettingSection(it) }
    }
}

/** Renders paired values, content, and actions with the app's controls. */
@Composable
fun PageItemRow(item: PageItem, page: Page, onValue: (Any?) -> Unit, onPress: () -> Unit) {
    PageItemContent(item, page, onValue, onPress)
}

@Composable
fun PageItemRow(item: PageItem, page: Page, modifier: Modifier, onValue: (Any?) -> Unit, onPress: () -> Unit) {
    Column(modifier.focusGroup()) {
        PageItemContent(item, page, onValue, onPress)
    }
}

@Composable
private fun PageItemContent(item: PageItem, page: Page, onValue: (Any?) -> Unit, onPress: () -> Unit) {
    key(page.source?.kind, page.source?.id, page.game, item.id, item.kind) {
        if (item.isPairedPageValue() && item.jobId == null) {
            PageValueRow(item, onValue)
        } else {
            val assets = LocalPageAssets.current
            when (item.kind) {
                "info" -> PageInfo(item)
                "rows" -> PageRows(item)
                "cards" -> PageCards(item)
                "button" -> PageButton(item, assets, onPress)
                "progress" -> assets?.let { item.boundPageJob(it.job) }?.let {
                    PageJobProgress(it, item.label)
                }
            }
        }
    }
}

@Composable
private fun PageValueRow(item: PageItem, onValue: (Any?) -> Unit) {
    val z = LocalControls.current.sizes
    val scope = pageScopeWord(item.scope, LocalControls.current.device)
    val restart = pageRestartWord(item.restart)
    val hint = listOfNotNull(scope, item.disabledReason ?: restart, item.help).joinToString(" · ")
    var focused by remember { mutableStateOf(false) }
    Column(
        Modifier.onFocusChanged { focused = it.hasFocus }.focusGroup(),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        if (item.canEditPageValue()) {
            EditablePageValue(item, onValue)
        } else {
            PageValue(item.label, item.valueLabel())
        }
        if (hint.isNotEmpty()) {
            // Keep space for the footer so moving focus does not move nearby rows. Why a row is
            // locked always shows: a touch tap does not focus it.
            CText(if (focused) hint else item.disabledReason.orEmpty(), z.hint, Modifier.padding(start = 16.dp))
        }
    }
}

@Composable
private fun PageValue(label: String, value: String) {
    val z = LocalControls.current.sizes
    LocalPageRow.current(label, Modifier, MygsColors.Foreground, Cue.NAVIGATE, null) {
        CText(value, z.row.copy(color = MygsColors.Muted), Modifier.widthIn(max = 200.dp))
    }
}

@Suppress("DEPRECATION")
@Composable
private fun PageInfo(item: PageItem) {
    val c = LocalControls.current
    val z = c.sizes
    val text = item.raw.optString("text")
    val clipboard = LocalClipboardManager.current
    val copy: (() -> Unit)? = if (item.raw.optBoolean("copy")) {
        { clipboard.setText(AnnotatedString(text)) }
    } else null
    Column(
        c.focus(Modifier.fillMaxWidth(), copy, z.radius, 0.02f, Cue.CONFIRM)
            .clip(RoundedCornerShape(z.radius)).background(MygsColors.Raised).padding(12.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        CText(item.label, z.row)
        CText(text, z.row.copy(color = MygsColors.Muted), maxLines = Int.MAX_VALUE)
    }
}

@Composable
private fun PageRows(item: PageItem) {
    if (item.values.isEmpty()) return
    Column(Modifier.focusGroup(), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        SettingSection(item.label)
        item.values.forEach { row -> key(row.key) { PageValue(row.label, row.value) } }
    }
}

private const val PAGE_CARD_COLUMNS = 4

fun pageCardColumns(width: Dp): Int = ((width + 16.dp) / 168.dp).toInt().coerceIn(1, PAGE_CARD_COLUMNS)

fun pageCardLineCount(size: Int, columns: Int): Int = (size + columns - 1) / columns

fun pageCardLine(cards: List<PageCard>, columns: Int, index: Int): List<PageCard> =
    cards.subList(index * columns, minOf(cards.size, (index + 1) * columns))

@Composable
private fun PageCards(item: PageItem) {
    if (item.cards.isEmpty()) return
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val columns = pageCardColumns(maxWidth)
        Column(Modifier.focusGroup(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            SettingSection(item.label)
            repeat(pageCardLineCount(item.cards.size, columns)) { index ->
                val line = pageCardLine(item.cards, columns, index)
                key(line.first().key) { PageCardLine(line, columns) }
            }
        }
    }
}

@Composable
private fun PageCardLine(line: List<PageCard>, columns: Int) {
    val c = LocalControls.current
    val z = c.sizes
    val assets = LocalPageAssets.current
    Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
        line.forEach { card -> key(card.key) {
            val image = card.image?.let { assets?.cardIcon?.invoke(it) }
            Row(
                c.focus(Modifier.weight(1f).height(76.dp), null, z.radius, 0.04f, Cue.CONFIRM)
                    .clip(RoundedCornerShape(z.radius)).background(MygsColors.Surface).padding(10.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                if (image != null) {
                    Image(image, null, Modifier.size(52.dp).clip(ArtShape),
                        contentScale = ContentScale.Crop, alpha = if (card.unlocked) 1f else 0.4f)
                }
                Column(Modifier.weight(1f)) {
                    CText(card.label, z.row.copy(
                        color = if (card.unlocked) MygsColors.Foreground else MygsColors.Muted,
                        fontWeight = FontWeight.SemiBold,
                    ))
                    if (card.detail.isNotEmpty()) CText(card.detail, z.caption)
                    card.description?.let { CText(it, z.caption) }
                }
            }
        } }
        repeat(columns - line.size) { Spacer(Modifier.weight(1f)) }
    }
}

/** Adds a section to its parent list, so a long rows or cards item costs only what fits on screen. */
fun LazyListScope.lazyGamePageSection(
    section: PageSection, page: Page, target: PageTarget, data: GamePanelData,
    lock: String?, running: Boolean, launch: (String) -> Unit, columns: Int,
    assets: PageAssets?, rowModifier: @Composable () -> Modifier = { Modifier },
) {
    val sectionKey = "page:${section.surface}:${section.id}"
    if (section.title != null || section.icon != null) item("$sectionKey:heading") {
        PageEntry(assets, rowModifier) { PageSectionHeading(section) }
    }
    for (entry in section.items) {
        val itemKey = "$sectionKey:item:${entry.id}"
        when (entry.kind) {
            "rows" -> if (entry.values.isNotEmpty()) {
                item("$itemKey:heading") { PageEntry(assets, rowModifier) { SettingSection(entry.label) } }
                items(entry.values, key = { "$itemKey:value:${it.key}" }) { row ->
                    PageEntry(assets, rowModifier) { PageValue(row.label, row.value) }
                }
            }
            "cards" -> if (entry.cards.isNotEmpty()) {
                item("$itemKey:heading") { PageEntry(assets, rowModifier) { SettingSection(entry.label) } }
                items(pageCardLineCount(entry.cards.size, columns), key = { "$itemKey:cards:${entry.cards[it * columns].key}" }) { index ->
                    PageEntry(assets, rowModifier) { PageCardLine(pageCardLine(entry.cards, columns, index), columns) }
                }
            }
            else -> item("$itemKey:control") {
                val reason = lock ?: "Not while the game is running".takeIf {
                    running && (entry.isPairedPageValue() || entry.raw.optBoolean("launch"))
                }
                PageEntry(assets, rowModifier) {
                    PageItemRow(entry.lockedForPage(reason), page,
                        onValue = { data.edit(target, section.id, entry.id, it) },
                        onPress = { data.press(target, section.id, entry.id, launch) })
                }
            }
        }
    }
}

@Composable
private fun PageEntry(assets: PageAssets?, modifier: @Composable () -> Modifier, content: @Composable () -> Unit) {
    androidx.compose.runtime.CompositionLocalProvider(LocalPageAssets provides assets) { Box(modifier()) { content() } }
}

@Composable
fun PageHeroButton(item: PageItem, modifier: Modifier, onPress: () -> Unit) =
    PageButton(item, LocalPageAssets.current, onPress, modifier, hero = true)

@Composable
private fun PageButton(
    item: PageItem, assets: PageAssets?, onPress: () -> Unit,
    modifier: Modifier = Modifier, hero: Boolean = false,
) {
    val c = LocalControls.current
    val z = c.sizes
    val opener = remember { FocusRequester() }
    val enabled = item.canPressPageButton()
    val question = item.raw.pageString("confirm")
    val danger = item.raw.optBoolean("danger")
    var confirming by remember(enabled, question) { mutableStateOf(false) }
    var restoreFocus by remember { mutableStateOf(false) }

    LaunchedEffect(confirming) {
        if (!confirming && restoreFocus) {
            withFrameNanos { }
            opener.requestFocus()
            restoreFocus = false
        }
    }

    val press: (() -> Unit)? = if (enabled) {
        { if (question == null) item.dispatchPageButton(false, onPress) else confirming = true }
    } else null
    val ink = when {
        !enabled -> MygsColors.Muted
        danger -> MygsColors.Danger
        else -> MygsColors.Foreground
    }
    val icon = item.icon?.let { assets?.icon?.invoke(it) }
    Column(Modifier.focusGroup().then(if (hero) Modifier.widthIn(max = 196.dp) else Modifier),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        val focus = modifier.focusRequester(opener)
        if (hero) {
            c.marquee(focus) {
                Row(
                    c.focus(it.height(44.dp), press, z.radius, 0.08f, Cue.CONFIRM)
                        .clip(RoundedCornerShape(z.radius)).background(MygsColors.Raised).padding(horizontal = 20.dp),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    icon?.let { Image(it, null, Modifier.size(18.dp)) }
                    CText(item.label, z.row.copy(color = ink, fontWeight = FontWeight.SemiBold))
                }
            }
        } else {
            LocalPageRow.current(item.label, focus, ink, Cue.CONFIRM, press) {
                icon?.let { Image(it, null, Modifier.size(24.dp)) }
            }
        }
        (item.disabledReason ?: item.help)?.let {
            CText(it, z.hint, Modifier.padding(start = 12.dp), maxLines = 2)
        }
        assets?.let { item.boundPageJob(it.job) }?.let { PageJobProgress(it, item.label) }
    }

    if (confirming && question != null) {
        fun close() {
            restoreFocus = true
            confirming = false
        }
        PageConfirmDialog(question, item.label, danger, ::close) {
            close()
            item.dispatchPageButton(true, onPress)
        }
    }
}

@Composable
fun PageConfirmDialog(
    question: String, action: String, danger: Boolean, dismiss: () -> Unit,
    dismissLabel: String = "Cancel", actionFirst: Boolean = false, detail: List<String> = emptyList(),
    /** B and a touch outside: [dismiss] unless the dismiss row is itself an answer. */
    back: () -> Unit = dismiss, accept: () -> Unit,
) {
    val z = LocalControls.current.sizes
    Dialog(onDismissRequest = back) {
        PadKeysInDialog()
        val first = remember { FocusRequester() }
        LaunchedEffect(Unit) { first.requestFocus() }
        Column(
            Modifier.widthIn(max = 480.dp).fillMaxWidth().clip(RoundedCornerShape(z.cardRadius))
                .background(MygsColors.Surface).padding(16.dp).onPreviewKeyEvent {
                    val isBack = it.key == Key.ButtonB || it.key == Key.Escape
                    if (isBack && it.type == KeyEventType.KeyUp) back()
                    isBack
                },
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            CText(question, z.infoTitle, maxLines = Int.MAX_VALUE)
            detail.forEach { CText(it, z.row.copy(color = MygsColors.Muted), maxLines = Int.MAX_VALUE) }
            val own = LocalAskButton.current
            val dismissRow: @Composable () -> Unit = {
                if (own != null) own(dismissLabel, (if (danger) Modifier.focusRequester(first) else Modifier).fillMaxWidth(), danger, false, MygsColors.Raised, dismiss)
                else LocalPageRow.current(
                    dismissLabel, if (danger) Modifier.focusRequester(first) else Modifier,
                    MygsColors.Foreground, Cue.NAVIGATE, dismiss,
                ) {}
            }
            val actionRow: @Composable () -> Unit = {
                if (own != null) own(action, (if (danger) Modifier else Modifier.focusRequester(first)).fillMaxWidth(), !danger, danger, MygsColors.Raised, accept)
                else LocalPageRow.current(
                    action, if (danger) Modifier else Modifier.focusRequester(first),
                    if (danger) MygsColors.Danger else MygsColors.Foreground, Cue.CONFIRM, accept,
                ) {}
            }
            if (actionFirst) actionRow()
            dismissRow()
            if (!actionFirst) actionRow()
        }
    }
}

@Composable
private fun PageJobProgress(job: GameJob, label: String) {
    val z = LocalControls.current.sizes
    val status = coverStatus(job)
    val ink = if (status.tone == Tone.FAILED) MygsColors.Danger else MygsColors.Accent
    val detail = listOfNotNull(
        status.label.takeUnless { it.isBlank() },
        status.percent?.takeUnless { status.busy }?.let { "$it%" },
    ).joinToString(" · ")
    Column(
        Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 4.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            CText(job.displayTitle ?: label, z.row, Modifier.weight(1f))
            CText(detail, z.row.copy(color = ink), maxLines = 2)
        }
        ProgressLine(status.percent?.let { it / 100f }, status.tone == Tone.RUNNING, ink, MygsColors.Line, Modifier.height(4.dp).clip(RoundedCornerShape(2.dp)))
    }
}

/** Something to fill in on a question ([app.mygs.core.asks.Question.items]): its control alone, with no words on whose value it is. */
@Composable
internal fun QuestionItemRow(item: PageItem, onValue: (Any?) -> Unit) = EditablePageValue(item, onValue)

@Composable
private fun EditablePageValue(item: PageItem, onValue: (Any?) -> Unit) {
    val raw = item.raw
    when (item.kind) {
        "switch" -> ToggleRow(item.label, item.value == true, onValue)
        "choice" -> {
            val options = raw.choices("options")
            if (options.isNotEmpty()) ChoiceRow(item.label, options, (item.value as? String).orEmpty(), onValue)
        }
        "multi" -> {
            val choices = raw.choices("options")
            val min = (raw.pageLong("min_items") ?: 0).toInt()
            val max = (raw.pageLong("max_items") ?: choices.size.toLong()).toInt()
            MultiChoiceRow(item.label, choices, item.selectedIds(), min, max, onValue)
        }
        "toggle_list" -> {
            val entries = raw.choices("entries", "id")
            val selected = item.selectedIds()
            if (entries.isNotEmpty()) SettingSection(item.label)
            // An orderable list (a mod load order) shows its order; it is changed on the desktop.
            val numbered = raw.optBoolean("orderable")
            entries.forEachIndexed { i, entry ->
                key(entry.value) {
                    ToggleRow(if (numbered) "${i + 1}. ${entry.label}" else entry.label, entry.value in selected, { on ->
                        val next = if (on) selected + entry.value else selected - entry.value
                        onValue(entries.map { it.value }.filter { it in next })
                    })
                }
            }
        }
        "slider" -> PageSlider(item) { onValue(it) }
        "number", "range" -> PageNumberEditor(item, onValue)
        "text" -> PageTextEditor(item, onValue)
        "colour" -> PageColourEditor(item, onValue)
    }
}

@Composable
private fun PageSlider(item: PageItem, onValue: (Long) -> Unit) {
    val raw = item.raw
    val min = raw.pageLong("min") ?: return
    val max = raw.pageLong("max") ?: return
    if (min > max) return
    val step = raw.pageStep()
    val value = (item.value as? Long ?: min).coerceIn(min, max)
    val stops = raw.numberStops()
    if (stops.isEmpty() && min >= Int.MIN_VALUE && max <= Int.MAX_VALUE && step <= Int.MAX_VALUE) {
        SliderRow(
            item.label, value.toInt(), { onValue(it.toLong()) },
            range = SliderRange(min.toInt(), max.toInt(), step.toInt()),
            format = { raw.formatPageNumber(it.toLong(), stops) },
        )
    } else {
        // Match the Int row's style while keeping the full i64 span and the served step.
        fun fraction(at: Long): Float = if (min == max) 0f else {
            ((at.coerceIn(min, max).toULong() - min.toULong()).toDouble() /
                (max.toULong() - min.toULong()).toDouble()).toFloat()
        }
        SliderTrackRow(
            item.label, raw.formatPageNumber(value, stops), fraction(value),
            stops.map { fraction(it.value) },
        ) { forward ->
            val next = stepPageNumber(value, min, max, step, forward)
            if (next != null) onValue(next)
            next != null
        }
    }
}

private fun stepPageNumber(value: Long, min: Long, max: Long, step: Long, forward: Boolean): Long? {
    val bound = if (forward) max else min
    val distance = if (forward) bound.toULong() - value.toULong() else value.toULong() - bound.toULong()
    val next = when {
        distance <= step.toULong() -> bound
        forward -> value + step
        else -> value - step
    }
    return next.takeIf { it != value }
}

@Composable
private fun PageNumberEditor(item: PageItem, onValue: (Any?) -> Unit) {
    val raw = item.raw
    val min = raw.pageLong("min") ?: Long.MIN_VALUE
    val max = raw.pageLong("max") ?: Long.MAX_VALUE
    if (min > max) return
    val step = raw.pageStep()
    val stops = raw.numberStops()
    val unit = raw.pageString("unit")
    val keyboard = if (min >= 0) KeyboardType.Number else KeyboardType.Text
    val presets = stops.map { Choice(it.value.toString(), raw.formatPageNumber(it.value, stops)) }
    val range = item.kind == "range"
    fun field(name: String, value: Any?) =
        SettingDraftField(listOfNotNull(name, unit).joinToString(" "), value?.toString().orEmpty(), keyboard, presets)

    val fields = if (range) {
        val endpoints = item.value as? List<*>
        listOf(field("Minimum", endpoints?.getOrNull(0)), field("Maximum", endpoints?.getOrNull(1)))
    } else {
        listOf(field("Value", item.value))
    }
    val onStep: ((Boolean) -> Boolean)? = if (range) null else { forward ->
        val current = item.value as? Long
        val next = if (current == null) 0L.coerceIn(min, max) else stepPageNumber(current, min, max, step, forward)
        if (next != null) onValue(next)
        next != null
    }

    SettingDraftRow(item.label, item.valueLabel(), fields, onStep = onStep) { draft ->
        val numbers = draft.map { it.trim().toLongOrNull() }
        val invalid = numbers.indexOfFirst { it == null || it !in min..max }
        when {
            invalid >= 0 -> SettingDraftError(invalid, numberError(raw.pageLong("min"), raw.pageLong("max")))
            range && numbers[0]!! > numbers[1]!! -> SettingDraftError(1, "Maximum must be at least the minimum")
            else -> {
                onValue(if (range) numbers else numbers.single())
                null
            }
        }
    }
}

private fun numberError(min: Long?, max: Long?): String = when {
    min != null && max != null -> "Enter a whole number from $min to $max"
    min != null -> "Enter a whole number of at least $min"
    max != null -> "Enter a whole number no greater than $max"
    else -> "Enter a whole number"
}

@Composable
private fun PageTextEditor(item: PageItem, onValue: (Any?) -> Unit) {
    val raw = item.raw
    val binding = raw.pageString("format") == "binding"
    val limit = raw.pageLong("max_len") ?: 1024L
    val value = item.value as? String
    val field = SettingDraftField(if (binding) "Control=Input" else "Value", value.orEmpty())
    SettingDraftRow(
        item.label, item.valueLabel(), listOf(field), raw.clearLabel(), onClear = { onValue(null) },
    ) { (text) ->
        val length = text.codePointCount(0, text.length)
        val allowsEmptyBinding = text.isEmpty() &&
            (raw.opt("nullable") == true || raw.pageString("default") == "")
        when {
            length > limit -> SettingDraftError(0, "Use at most $limit characters")
            binding && !allowsEmptyBinding && (length > 1024 || !text.isBinding()) ->
                SettingDraftError(0, "Use Control=Input on one line")
            else -> {
                onValue(text)
                null
            }
        }
    }
}

private fun String.isBinding(): Boolean {
    val pair = split('=', limit = 2)
    return pair.size == 2 && pair.all { it.isNotBlank() } && none { it.isISOControl() }
}

private val colourHex = Regex("#[0-9a-fA-F]{6}")

@Composable
private fun PageColourEditor(item: PageItem, onValue: (Any?) -> Unit) {
    val raw = item.raw
    val field = SettingDraftField(
        "#rrggbb", (item.value as? String).orEmpty(),
        presets = raw.choices("palette"),
    )
    SettingDraftRow(
        item.label, item.valueLabel(), listOf(field), raw.clearLabel(), onClear = { onValue(null) },
    ) { (text) ->
        val hex = text.trim()
        when {
            hex.isEmpty() && raw.opt("nullable") == true -> {
                onValue(null)
                null
            }
            !colourHex.matches(hex) -> SettingDraftError(0, "Use #rrggbb")
            else -> {
                onValue(hex.lowercase())
                null
            }
        }
    }
}

private fun JSONObject.clearLabel(): String? =
    if (opt("nullable") == true) pageString("null_label") ?: "Not set" else null

private fun JSONObject.choices(key: String, id: String = "value"): List<Choice<String>> =
    pageObjects(key).mapNotNull { entry ->
        val value = entry.pageString(id) ?: return@mapNotNull null
        val label = entry.pageString("label") ?: return@mapNotNull null
        Choice(value, label)
    }

private data class PageNumberStop(val value: Long, val label: String?)

private fun JSONObject.numberStops(): List<PageNumberStop> = pageObjects("stops").mapNotNull { stop ->
    stop.pageLong("value")?.let { PageNumberStop(it, stop.pageString("label")) }
}

private fun JSONObject.pageStep(): Long = pageLong("step")?.takeIf { it > 0 } ?: 1L

private fun JSONObject.formatPageNumber(value: Long, stops: List<PageNumberStop> = numberStops()): String {
    val unit = pageString("unit")
    val label = stops.firstOrNull { it.value == value }?.label
    val measure = if (unit.isNullOrEmpty()) value.toString() else "$value $unit"
    return if (label == null) measure else "$label · $measure"
}

private fun PageItem.selectedIds(): Set<String> =
    (value as? List<*>)?.filterIsInstance<String>()?.toSet().orEmpty()

private fun PageItem.valueLabel(): String {
    fun selected(options: List<Choice<String>>): String {
        val ids = selectedIds()
        return options.filter { it.value in ids }.joinToString(", ") { it.label }
    }
    return when (kind) {
        "switch" -> when (value) {
            true -> "On"
            false -> "Off"
            else -> ""
        }
        "choice" -> raw.choices("options").firstOrNull { it.value == value }?.label.orEmpty()
        "multi" -> selected(raw.choices("options"))
        "toggle_list" -> selected(raw.choices("entries", "id"))
        "slider", "number" -> (value as? Long)?.let { raw.formatPageNumber(it) }.orEmpty()
        "range" -> (value as? List<*>)?.filterIsInstance<Long>()
            ?.joinToString(" – ") { raw.formatPageNumber(it) }.orEmpty()
        "colour" -> raw.choices("palette").firstOrNull { it.value == value }?.label
            ?: (value as? String)?.takeIf { it.isNotEmpty() } ?: raw.clearLabel().orEmpty()
        else -> (value as? String)?.takeIf { it.isNotEmpty() } ?: raw.clearLabel().orEmpty()
    }
}
