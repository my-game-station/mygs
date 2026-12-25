package app.mygs.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.toggleableState
import androidx.compose.ui.state.ToggleableState
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import app.mygs.core.settings.Choice

// Controls for paired pages.

/** A track shared by Int settings and paired pages with i64 bounds. */
@Composable
internal fun SliderTrackRow(
    label: String,
    value: String,
    fraction: Float,
    marks: List<Float>,
    modifier: Modifier = Modifier,
    valueWidth: Modifier = Modifier.widthIn(min = 84.dp, max = 220.dp),
    onStep: (Boolean) -> Boolean,
) {
    val c = LocalControls.current
    val z = c.sizes
    SettingRow(label, modifier.adjust { c.cue(if (onStep(it > 0)) Cue.NAVIGATE else Cue.ERROR) }) {
        SliderTrack(fraction, marks, Modifier.width(132.dp))
        CText(
            value, z.row.copy(fontWeight = FontWeight.SemiBold, textAlign = TextAlign.End),
            Modifier.padding(start = 12.dp).then(valueWidth),
        )
    }
}

internal data class SettingDraftField(
    val label: String,
    val value: String,
    val keyboard: KeyboardType = KeyboardType.Text,
    val presets: List<Choice<String>> = emptyList(),
)

internal data class SettingDraftError(val field: Int, val message: String)

/** The editor owns its draft until the row's validator accepts it. */
@Composable
internal fun SettingDraftRow(
    label: String,
    summary: String,
    fields: List<SettingDraftField>,
    clearLabel: String? = null,
    onClear: () -> Unit = {},
    onStep: ((Boolean) -> Boolean)? = null,
    modifier: Modifier = Modifier,
    onSave: (List<String>) -> SettingDraftError?,
) {
    val c = LocalControls.current
    val z = c.sizes
    val keyboard = LocalSoftwareKeyboardController.current
    val menu = LocalSettingMenu.current
    val opener = remember { FocusRequester() }
    val inputs = remember(fields.size) { List(fields.size) { FocusRequester() } }
    var draft by remember { mutableStateOf<List<String>?>(null) }
    var error by remember { mutableStateOf<SettingDraftError?>(null) }

    fun close(restoreFocus: Boolean) {
        keyboard?.hide()
        if (restoreFocus) opener.requestFocus()
        draft = null
        error = null
    }

    val current = draft
    val open = current != null
    BackHandler(open && menu?.open == null) { close(true) }
    if (open) {
        DisposableEffect(Unit) {
            val unbind = c.bindBack { close(true) }
            onDispose { unbind(draft != null) }
        }
        LaunchedEffect(Unit) {
            inputs.first().requestFocus()
            keyboard?.show()
        }
    }

    Column(
        Modifier.onFocusChanged { if (open && !it.hasFocus && menu?.open == null) close(false) }
            .onPreviewKeyEvent {
                val back = it.key == Key.Escape || it.key == Key.ButtonB
                if (open && back && it.type == KeyEventType.KeyUp) close(true)
                open && back
            }.focusGroup(),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        val step = if (!open && onStep != null) Modifier.adjust {
            c.cue(if (onStep(it > 0)) Cue.NAVIGATE else Cue.ERROR)
        } else Modifier
        LinkRow(label, summary, modifier.focusRequester(opener).then(step)) {
            if (open) close(true) else draft = fields.map { it.value }
        }
        if (current != null) {
            fun change(index: Int, value: String) {
                draft = draft?.mapIndexed { i, text -> if (index == i) value else text }
                error = null
            }
            fun save() {
                // Read the state here so a just-entered final character is included.
                val invalid = onSave(draft ?: return)
                if (invalid == null) close(true) else {
                    error = invalid
                    inputs[invalid.field].requestFocus()
                    c.cue(Cue.ERROR)
                }
            }
            fields.forEachIndexed { index, field ->
                val advance: () -> Unit = if (index == fields.lastIndex) ::save else {
                    { inputs[index + 1].requestFocus() }
                }
                Row(
                    Modifier.fillMaxWidth().heightIn(min = z.rowHeight)
                        .clip(RoundedCornerShape(z.radius)).background(MygsColors.Surface).padding(horizontal = 16.dp),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    CText(field.label, z.row, Modifier.weight(1f))
                    BasicTextField(
                        current[index], { change(index, it) },
                        Modifier.weight(1f).focusRequester(inputs[index]).onPreviewKeyEvent {
                            val enter = it.key == Key.Enter || it.key == Key.NumPadEnter
                            if (enter && it.type == KeyEventType.KeyUp) advance()
                            enter
                        }.padding(vertical = 10.dp),
                        textStyle = z.row,
                        singleLine = true,
                        cursorBrush = SolidColor(MygsColors.Accent),
                        keyboardOptions = KeyboardOptions(
                            keyboardType = field.keyboard,
                            imeAction = if (index == fields.lastIndex) ImeAction.Done else ImeAction.Next,
                        ),
                        keyboardActions = KeyboardActions(onNext = { advance() }, onDone = { save() }),
                    )
                }
                if (field.presets.isNotEmpty()) {
                    ChoiceRow(field.label + " presets", field.presets, current[index], { choice ->
                        change(index, choice)
                        inputs[index].requestFocus()
                    })
                }
            }
            error?.let {
                CText(it.message, z.hint.copy(color = MygsColors.Danger), Modifier.padding(start = 16.dp), maxLines = 2)
            }
            LinkRow("Save", "", onClick = ::save)
            if (clearLabel != null) LinkRow(clearLabel, "") {
                onClear()
                close(true)
            }
        }
    }
}

@Composable
internal fun MultiChoiceRow(
    label: String,
    choices: List<Choice<String>>,
    selected: Set<String>,
    min: Int,
    max: Int,
    onSave: (List<String>) -> Unit,
) {
    val c = LocalControls.current
    val z = c.sizes
    val opener = remember { FocusRequester() }
    var draft by remember { mutableStateOf<Set<String>?>(null) }
    var invalid by remember { mutableStateOf(false) }
    LinkRow(label, choices.filter { it.value in selected }.joinToString(", ") { it.label }, Modifier.focusRequester(opener)) {
        invalid = false
        draft = selected
    }
    val current = draft
    var restoreFocus by remember { mutableStateOf(false) }
    LaunchedEffect(current != null) {
        if (current == null && restoreFocus) {
            withFrameNanos { }
            opener.requestFocus()
            restoreFocus = false
        }
    }
    if (current == null) return

    fun close() {
        restoreFocus = true
        draft = null
    }

    Dialog(onDismissRequest = ::close) {
        PadKeysInDialog()
        val first = remember { FocusRequester() }
        LaunchedEffect(Unit) { first.requestFocus() }
        Column(
            Modifier.widthIn(max = 480.dp).fillMaxWidth().clip(RoundedCornerShape(z.cardRadius))
                .background(MygsColors.Surface).padding(16.dp).onPreviewKeyEvent {
                    val back = it.key == Key.ButtonB || it.key == Key.Escape
                    if (back && it.type == KeyEventType.KeyUp) close()
                    back
                },
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            SettingSection(label)
            Column(
                Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                choices.forEachIndexed { index, choice ->
                    key(choice.value) {
                        val checked = choice.value in current
                        val focus = if (index == 0) Modifier.focusRequester(first) else Modifier
                        SettingRow(
                            choice.label,
                            focus.semantics {
                                role = Role.Checkbox
                                toggleableState = if (checked) ToggleableState.On else ToggleableState.Off
                            },
                            onClick = {
                                draft = if (checked) current - choice.value else current + choice.value
                                invalid = false
                            },
                        ) {
                            val shape = RoundedCornerShape(4.dp)
                            Box(
                                Modifier.size(20.dp).clip(shape)
                                    .background(if (checked) MygsColors.Accent else MygsColors.Surface)
                                    .border(1.dp, if (checked) MygsColors.Accent else MygsColors.Muted, shape),
                                contentAlignment = Alignment.Center,
                            ) {
                                if (checked) SettingIcon(R.drawable.ic_check, 16.dp, MygsColors.OnAccent)
                            }
                        }
                    }
                }
            }
            if (invalid) {
                CText(
                    if (min == max) "Choose $min" else "Choose $min to $max",
                    z.hint.copy(color = MygsColors.Danger),
                )
            }
            val doneFocus = if (choices.isEmpty()) Modifier.focusRequester(first) else Modifier
            LinkRow("Done", "", doneFocus) {
                if (current.size in min..max) {
                    onSave(choices.map { it.value }.filter { it in current })
                    close()
                } else {
                    invalid = true
                    c.cue(Cue.ERROR)
                }
            }
        }
    }
}
