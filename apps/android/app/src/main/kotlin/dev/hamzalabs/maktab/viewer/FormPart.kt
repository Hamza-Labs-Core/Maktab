package dev.hamzalabs.maktab.viewer

import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Checkbox
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.unit.dp
import dev.hamzalabs.maktab.R
import dev.hamzalabs.maktab.core.generated.FieldIssue
import dev.hamzalabs.maktab.core.generated.FieldType
import dev.hamzalabs.maktab.core.generated.FormFieldInfo
import dev.hamzalabs.maktab.core.generated.FormInfo
import dev.hamzalabs.maktab.core.generated.MobileException
import dev.hamzalabs.maktab.core.generated.StudioCommand
import dev.hamzalabs.maktab.ui.ToolButton

/** The fields of a PDF form, one below the other. */
@Composable
internal fun FormPart(studio: Studio, onError: (MobileException) -> Unit) {
    val model = studio.model
    var form by remember { mutableStateOf<FormInfo?>(null) }
    LaunchedEffect(model.changes) {
        form = try {
            model.withSession { it.formFields() }
        } catch (error: MobileException) {
            studio.say(refusal(error))
            null
        }
    }
    val shown = form ?: return
    Row(verticalAlignment = Alignment.CenterVertically) {
        Text(
            if (shown.missing > 0u) stringResource(R.string.form_missing, "${shown.missing}") else "",
            Modifier.weight(1f).padding(horizontal = 8.dp).testTag("form-missing"),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        ToolButton(R.drawable.ic_delete, R.string.form_clear) { studio.act(StudioCommand.ClearForm) {} }
    }
    if (shown.more) Text(stringResource(R.string.form_more), Modifier.padding(horizontal = 8.dp))
    LazyColumn {
        itemsIndexed(shown.fields) { index, field ->
            Column(Modifier.fillMaxWidth().padding(vertical = 6.dp).testTag("field")) {
                Field(studio, index.toUInt(), field, onError)
            }
        }
    }
}

@Composable
private fun Field(studio: Studio, at: UInt, field: FormFieldInfo, onError: (MobileException) -> Unit) = when (field.kind) {
    FieldType.TEXT -> TextPart(studio, at, field, onError)
    FieldType.CHECK_BOX, FieldType.RADIO -> Boxes(studio, at, field)
    FieldType.ITEM_LIST -> Items(studio, at, field)
    FieldType.COMBO -> {
        if (field.freeText) TextPart(studio, at, field, onError)
        Items(studio, at, field)
    }
}

/** The name of a field, and whether it must be filled in. */
@Composable
private fun name(field: FormFieldInfo): String =
    if (field.required) field.label + " · " + stringResource(R.string.form_required) else field.label

@Composable
private fun TextPart(studio: Studio, at: UInt, field: FormFieldInfo, onError: (MobileException) -> Unit) {
    val model = studio.model
    var value by remember(field.text) { mutableStateOf(field.text) }
    var issue by remember { mutableStateOf<FieldIssue?>(null) }
    // The text that `issue` is about. The answer comes a moment after the text was typed.
    var checked by remember { mutableStateOf(field.text) }
    var focused by remember { mutableStateOf(false) }
    LaunchedEffect(value) {
        issue = if (value == field.text) null else try {
            model.withSession { it.checkField(at, value) }
        } catch (_: MobileException) {
            null
        }
        checked = value
    }

    // Text that was refused is never sent, not even when the sheet goes away.
    fun ready() = value != field.text && (issue == null || checked != value)

    fun save() {
        if (ready()) studio.act(StudioCommand.FillText(at, value)) {}
    }
    // The sheet was pulled down, or the field was scrolled away, before the field was left.
    val left by rememberUpdatedState(newValue = {
        if (ready()) model.changeLater(StudioCommand.FillText(at, value), onError)
    })
    DisposableEffect(Unit) { onDispose { left() } }
    OutlinedTextField(
        value,
        { value = it },
        Modifier.fillMaxWidth().testTag("field-text").onFocusChanged {
            if (focused && !it.isFocused) save()
            focused = it.isFocused
        },
        enabled = !field.readOnly,
        label = { Text(name(field)) },
        isError = issue != null,
        supportingText = issue?.let { { Text(stringResource(problem(it)), Modifier.testTag("field-issue")) } },
        singleLine = !field.multiline,
        textStyle = MaterialTheme.typography.bodyLarge.copy(textDirection = TextDirection.Content),
        keyboardOptions = KeyboardOptions(imeAction = if (field.multiline) ImeAction.Default else ImeAction.Done),
        keyboardActions = KeyboardActions(onDone = { save() }),
    )
}

@Composable
private fun Boxes(studio: Studio, at: UInt, field: FormFieldInfo) {
    fun mark(button: UInt?) = studio.act(StudioCommand.MarkBox(at, button)) {}
    if (field.kind == FieldType.CHECK_BOX && field.buttons <= 1u) {
        val on = field.marked != null
        Row(
            Modifier.fillMaxWidth()
                .toggleable(on, enabled = !field.readOnly, role = Role.Checkbox) { mark(if (it) 0u else null) }
                .padding(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Checkbox(on, null, enabled = !field.readOnly)
            Text(name(field), Modifier.padding(start = 12.dp))
        }
        return
    }
    Text(name(field), Modifier.padding(horizontal = 8.dp))
    for (button in 0u until field.buttons) {
        val on = field.marked == button
        Row(
            Modifier.fillMaxWidth()
                .selectable(on, enabled = !field.readOnly, role = Role.RadioButton) {
                    // Only a box can be turned off again.
                    mark(if (on && field.kind == FieldType.CHECK_BOX) null else button)
                }
                .padding(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            RadioButton(on, null, enabled = !field.readOnly)
            Text(
                field.options.getOrNull(button.toInt()) ?: stringResource(R.string.form_box, "${button + 1u}"),
                Modifier.padding(start = 12.dp),
            )
        }
    }
}

@Composable
private fun Items(studio: Studio, at: UInt, field: FormFieldInfo) {
    fun choose(items: List<UInt>) = studio.act(StudioCommand.ChooseItems(at, items)) {}
    if (field.multiple) {
        Text(name(field), Modifier.padding(horizontal = 8.dp))
        field.options.forEachIndexed { index, option ->
            val item = index.toUInt()
            val on = item in field.items
            Row(
                Modifier.fillMaxWidth()
                    .toggleable(on, enabled = !field.readOnly, role = Role.Checkbox) {
                        choose(if (it) (field.items + item).sorted() else field.items - item)
                    }
                    .padding(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Checkbox(on, null, enabled = !field.readOnly)
                Text(option, Modifier.padding(start = 12.dp))
            }
        }
        return
    }
    var open by remember { mutableStateOf(false) }
    Row(verticalAlignment = Alignment.CenterVertically) {
        // Above it is the text field of the same name.
        if (!field.freeText) Text(name(field), Modifier.weight(1f).padding(horizontal = 8.dp))
        Box {
            // A drop-down list keeps the text of what was chosen.
            val drop = field.kind == FieldType.COMBO
            val chosen = if (drop) field.text else field.items.firstOrNull()?.let { field.options.getOrNull(it.toInt()) }
            TextButton({ open = true }, enabled = !field.readOnly) {
                Text(chosen?.takeIf(String::isNotBlank) ?: stringResource(R.string.form_choose))
            }
            DropdownMenu(open, { open = false }) {
                field.options.forEachIndexed { index, option ->
                    DropdownMenuItem(
                        text = { Text(option) },
                        onClick = {
                            open = false
                            if (drop) studio.act(StudioCommand.FillText(at, option)) {} else choose(listOf(index.toUInt()))
                        },
                    )
                }
            }
        }
    }
}

@StringRes
private fun problem(issue: FieldIssue): Int = when (issue) {
    FieldIssue.READ_ONLY -> R.string.issue_read_only
    FieldIssue.DATE -> R.string.issue_date
    FieldIssue.NUMBER -> R.string.issue_number
    FieldIssue.DIGITS -> R.string.issue_digits
    FieldIssue.LETTER -> R.string.issue_letter
    FieldIssue.TOO_LONG -> R.string.issue_too_long
}
