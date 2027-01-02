package dev.hamzalabs.maktab.viewer

import androidx.annotation.StringRes
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.hamzalabs.maktab.R
import dev.hamzalabs.maktab.core.generated.EditBlock
import dev.hamzalabs.maktab.core.generated.EditTarget
import dev.hamzalabs.maktab.core.generated.MobileException
import dev.hamzalabs.maktab.core.generated.TextChange
import dev.hamzalabs.maktab.ui.Sheet
import dev.hamzalabs.maktab.ui.ToolButton
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

/** Choose a paragraph or a cell and type. Every finished word is saved at once. */
@Composable
fun EditSheet(model: ViewerModel, onError: (MobileException) -> Unit, onClose: () -> Unit) =
    Sheet(onClose, whole = true) {
        val blocks = remember { mutableStateListOf<EditBlock>() }
        var loaded by remember { mutableStateOf(false) }
        var chosen by remember { mutableStateOf<Int?>(null) }
        LaunchedEffect(Unit) {
            loadEditBlocks(
                read = model::blocks,
                onPage = { page ->
                    blocks += page
                    loaded = true
                },
                onRefused = { error ->
                    onError(error)
                    onClose()
                },
            )
        }
        Column(Modifier.imePadding().navigationBarsPadding().padding(horizontal = 16.dp)) {
            val open = chosen
            if (open != null) {
                Editor(blocks[open], model, onError) { block, done ->
                    blocks[open] = block
                    if (done) chosen = null
                }
            } else if (!loaded) {
                EditHeading(R.string.opening, "edit-loading")
            } else if (blocks.isEmpty()) {
                EditHeading(R.string.edit_empty, "edit-empty")
            } else {
                // Replace the loading heading and compose the rows together on the first page.
                EditHeading(R.string.edit_hint, "edit-ready")
                LazyColumn {
                    itemsIndexed(blocks) { index, block ->
                        Row(
                            Modifier.fillMaxWidth().clickable { chosen = index }.padding(8.dp, 14.dp).testTag("block"),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            cellName(block.target)?.let {
                                Text(it, Modifier.padding(end = 12.dp), color = MaterialTheme.colorScheme.onSurfaceVariant)
                            }
                            Text(
                                block.text,
                                Modifier.weight(1f),
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                                style = LocalText.copy(textDirection = direction(block)),
                            )
                        }
                        HorizontalDivider()
                    }
                }
            }
        }
    }

// Compose tests can resume an effect on the worker that finished the read. ViewerModel.blocks
// does the native work on IO, but every result belongs to the sheet on Main.
internal suspend fun loadEditBlocks(
    read: suspend (Int) -> List<EditBlock>,
    onPage: (List<EditBlock>) -> Unit,
    onRefused: (MobileException) -> Unit,
) = withContext(Dispatchers.Main.immediate) {
    var first = 0
    do {
        val page = try {
            read(first)
        } catch (error: MobileException) {
            ensureActive()
            onRefused(error)
            return@withContext
        }
        ensureActive()
        onPage(page)
        first += page.size
    } while (page.size == ViewerModel.BLOCKS.toInt() && first < MOST)
}

@Composable
private fun EditHeading(@StringRes text: Int, tag: String) {
    Text(stringResource(text), Modifier.padding(8.dp).testTag(tag), style = MaterialTheme.typography.titleMedium)
}

@Composable
private fun Editor(block: EditBlock, model: ViewerModel, onError: (MobileException) -> Unit, onChange: (EditBlock, Boolean) -> Unit) {
    val scope = rememberCoroutineScope()
    val input = remember { TextInput(block.text) }
    // One edit after the other, each on top of the text that the last one left.
    val turn = remember { Mutex() }
    var value by remember { mutableStateOf(input.value) }
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { focus.requestFocus() }

    suspend fun save(next: () -> Pair<TextChange, Boolean>?): Boolean = turn.withLock {
        val (change, ime) = next() ?: return@withLock true
        try {
            val saved = model.edit(block, change, ime)
            input.accepted(saved.text)
            onChange(saved, false)
            true
        } catch (error: MobileException) {
            input.refused()
            value = input.value
            onError(error)
            false
        }
    }

    Row(verticalAlignment = Alignment.CenterVertically) {
        Text(
            cellName(block.target) ?: stringResource(R.string.edit_text),
            Modifier.weight(1f).padding(8.dp),
            style = MaterialTheme.typography.titleMedium,
        )
        ToolButton(R.drawable.ic_check, R.string.close) {
            scope.launch { if (save(input::pending)) onChange(block.copy(text = input.saved), true) }
        }
    }
    val paragraph = (block.target as? EditTarget.Paragraph)?.block
    if (paragraph != null && model.info.studio) {
        LookBar(
            model,
            paragraph,
            value.selection,
            ready = { save(input::pending) },
            // Another direction of the paragraph is another one of the text field.
            onChanged = { onChange(model.withSession { it.editBlock(block.target) }, false) },
            onError = onError,
        )
    }
    OutlinedTextField(
        value,
        { next ->
            val finished = input.typed(next) != null
            value = input.value
            if (finished) scope.launch { save(input::pending) }
        },
        Modifier.fillMaxWidth().padding(bottom = 16.dp).focusRequester(focus).testTag("editor"),
        textStyle = LocalText.copy(textDirection = direction(block)),
    )
}

private val LocalText @Composable get(): TextStyle =
    MaterialTheme.typography.bodyLarge.copy(color = MaterialTheme.colorScheme.onSurface)

/** The direction of the paragraph and not of the app. */
private fun direction(block: EditBlock) = if (block.rtl) TextDirection.ContentOrRtl else TextDirection.ContentOrLtr

/** The name of a cell as in every spreadsheet, or null for a paragraph. */
fun cellName(target: EditTarget): String? {
    val cell = target as? EditTarget.Cell ?: return null
    var column = cell.col.toInt() + 1
    val letters = StringBuilder()
    while (column > 0) {
        column--
        letters.insert(0, 'A' + column % 26)
        column /= 26
    }
    return "$letters${cell.row.toInt() + 1}"
}

private const val MOST = 2_000
