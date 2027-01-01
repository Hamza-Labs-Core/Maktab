package dev.hamzalabs.maktab.viewer

import android.app.Activity
import android.content.Intent
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.ScrollableTabRow
import androidx.compose.material3.Snackbar
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Tab
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.fragment.app.FragmentActivity
import dev.hamzalabs.maktab.R
import dev.hamzalabs.maktab.core.generated.EngineKind
import dev.hamzalabs.maktab.core.generated.ExportChoice
import dev.hamzalabs.maktab.core.generated.MobileException
import dev.hamzalabs.maktab.core.generated.SaveReport
import dev.hamzalabs.maktab.sign.SignSheet
import dev.hamzalabs.maktab.sign.SignatureBadge
import dev.hamzalabs.maktab.ui.LocalDark
import dev.hamzalabs.maktab.ui.ToolButton
import dev.hamzalabs.maktab.ui.ToolSwitch
import dev.hamzalabs.maktab.ui.words
import kotlinx.coroutines.launch

private enum class Panel { NONE, EDIT, STUDIO, SIGN }

@Composable
fun ViewerScreen(model: ViewerModel, activity: FragmentActivity, onBack: () -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val notes = remember { SnackbarHostState() }
    val dark = LocalDark.current
    var darkPages by rememberSaveable(dark) { mutableStateOf(dark) }
    var pen by rememberSaveable { mutableStateOf(false) }
    var panel by rememberSaveable { mutableStateOf(Panel.NONE) }
    var page by rememberSaveable { mutableIntStateOf(0) }
    val info = model.info
    val sheets = info.surfaces.firstOrNull()?.sheet == true

    fun tell(error: MobileException) {
        scope.launch { notes.showSnackbar(context.getString(refusal(error))) }
    }

    fun step(work: suspend () -> Boolean) {
        scope.launch {
            try {
                work()
            } catch (error: MobileException) {
                tell(error)
            }
        }
    }

    var choosing by remember { mutableStateOf(false) }
    var suffix by rememberSaveable { mutableStateOf(info.fileExtension) }
    val saver = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        val uri = result.data?.data
        if (result.resultCode == Activity.RESULT_OK && uri != null) scope.launch {
            try {
                val left = model.export(uri, suffix)
                notes.showSnackbar(context.getString(if (left > 0) R.string.ink_left_out else R.string.exported))
            } catch (error: MobileException) {
                tell(error)
            }
        }
    }

    fun offer(choice: ExportChoice) {
        choosing = false
        suffix = choice.suffix
        val name = model.title.ifEmpty { "Maktab" }.substringBeforeLast('.')
        saver.launch(Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = choice.mime
            putExtra(Intent.EXTRA_TITLE, "$name.$suffix")
        })
    }

    Scaffold(
        topBar = {
            TopAppBar(
                navigationIcon = { ToolButton(R.drawable.ic_back, R.string.back, onClick = onBack) },
                title = {
                    Text(
                        model.title,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        style = MaterialTheme.typography.titleMedium,
                    )
                },
                actions = {
                    if (model.history.canUndo || model.history.canRedo) {
                        ToolButton(R.drawable.ic_undo, R.string.undo_edit, enabled = model.history.canUndo) {
                            step(model::undoEdit)
                        }
                        ToolButton(R.drawable.ic_redo, R.string.redo_edit, enabled = model.history.canRedo) {
                            step(model::redoEdit)
                        }
                    }
                    ToolSwitch(R.drawable.ic_page_dark, R.string.page_colour, darkPages) { darkPages = it }
                    Box {
                        ToolButton(R.drawable.ic_export, R.string.export) {
                            if (info.exports.size == 1) offer(info.exports.first()) else choosing = true
                        }
                        DropdownMenu(expanded = choosing, onDismissRequest = { choosing = false }) {
                            info.exports.forEach { choice ->
                                DropdownMenuItem(
                                    text = { Text(stringResource(R.string.export) + " · " + choice.suffix.uppercase()) },
                                    onClick = { offer(choice) },
                                )
                            }
                        }
                    }
                },
                colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.background),
            )
        },
        bottomBar = {
            Surface(color = MaterialTheme.colorScheme.surfaceContainer) {
                Column(Modifier.navigationBarsPadding()) {
                    if (sheets && info.surfaces.size > 1) {
                        ScrollableTabRow(page, edgePadding = 8.dp, containerColor = MaterialTheme.colorScheme.surfaceContainer) {
                            info.surfaces.indices.forEach { index ->
                                Tab(index == page, { page = index }, text = { Text(stringResource(R.string.sheet, "${index + 1}")) })
                            }
                        }
                    }
                    Row(
                        Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 4.dp),
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        // A document that is not whole is only shown.
                        if (!info.partial) {
                            ToolSwitch(R.drawable.ic_pen, R.string.pen, pen) { pen = it }
                            if (model.strokes.isNotEmpty()) {
                                ToolButton(R.drawable.ic_undo, R.string.undo, onClick = model::undoStroke)
                            }
                        }
                        if (info.editable) {
                            ToolButton(R.drawable.ic_edit, R.string.edit, Modifier.testTag("edit")) { panel = Panel.EDIT }
                        }
                        // The look of a paragraph is changed where its text is.
                        if (info.studio && info.engine != EngineKind.NOSOS) {
                            val (icon, name) = studioTool(info.engine)
                            ToolButton(icon, name, Modifier.testTag("studio")) { panel = Panel.STUDIO }
                        }
                        model.signatures?.let { SignatureBadge(it) { panel = Panel.SIGN } }
                        Spacer(Modifier.weight(1f))
                        model.save?.let { SaveBadge(it) }
                        if (!sheets && info.surfaces.size > 1) {
                            Text(
                                stringResource(R.string.page_count, "${page + 1}", "${info.surfaces.size}"),
                                Modifier.padding(horizontal = 12.dp).testTag("page"),
                                style = MaterialTheme.typography.labelLarge,
                            )
                        }
                    }
                }
            }
        },
        snackbarHost = { SnackbarHost(notes) { Snackbar(it, Modifier.testTag("note")) } },
    ) { inner ->
        Column(Modifier.padding(inner).fillMaxSize()) {
            if (info.partial) Notice(R.string.partial)
            val failure = model.failure
            if (failure != null) {
                Notice(words(failure))
            } else {
                // The values are read here, so that a change of any of them draws the paper again.
                val frame = model.frame
                val strokes = model.strokes
                AndroidView(
                    factory = { base -> DocumentCanvas(base, model).apply { onRefused = ::tell } },
                    modifier = Modifier.fillMaxSize().background(MaterialTheme.colorScheme.surfaceContainerHigh).testTag("paper"),
                    update = { canvas ->
                        canvas.darkPages = darkPages
                        canvas.penMode = pen && !info.partial
                        canvas.only = if (sheets) page else null
                        canvas.onPage = { if (!sheets) page = it }
                        canvas.contentDescription = model.title
                        canvas.follow(info, frame, strokes.size)
                    },
                )
            }
        }
    }

    when (panel) {
        Panel.NONE -> Unit
        Panel.EDIT -> EditSheet(model, ::tell) { panel = Panel.NONE }
        Panel.STUDIO -> StudioSheet(model, page, ::tell) { panel = Panel.NONE }
        Panel.SIGN -> SignSheet(model, activity) { panel = Panel.NONE }
    }
}

@Composable
private fun Notice(text: Int) = Box(
    Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.errorContainer).padding(16.dp, 10.dp),
) {
    Text(stringResource(text), color = MaterialTheme.colorScheme.onErrorContainer, style = MaterialTheme.typography.bodyMedium)
}

/** Whether changes are only on this phone, and how many wait to be sent. */
@Composable
private fun SaveBadge(save: SaveReport) {
    val arabic = LocalConfiguration.current.locales[0].language == "ar"
    Row(Modifier.padding(horizontal = 8.dp).testTag("saved"), verticalAlignment = Alignment.CenterVertically) {
        Icon(
            painterResource(if (save.synced) R.drawable.ic_check else R.drawable.ic_saved),
            null,
            Modifier.size(18.dp),
            tint = MaterialTheme.colorScheme.primary,
        )
        Spacer(Modifier.width(6.dp))
        Text(if (arabic) save.labelAr else save.labelEn, style = MaterialTheme.typography.labelLarge)
    }
}
