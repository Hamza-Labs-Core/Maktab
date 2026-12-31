package dev.hamzalabs.maktab.viewer

import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.hamzalabs.maktab.R
import dev.hamzalabs.maktab.core.generated.ArrangeWay
import dev.hamzalabs.maktab.core.generated.EngineKind
import dev.hamzalabs.maktab.core.generated.LayerInfo
import dev.hamzalabs.maktab.core.generated.MobileException
import dev.hamzalabs.maktab.core.generated.ObjectKind
import dev.hamzalabs.maktab.core.generated.SlideObject
import dev.hamzalabs.maktab.core.generated.StudioCommand
import dev.hamzalabs.maktab.ui.Sheet
import dev.hamzalabs.maktab.ui.ToolButton
import dev.hamzalabs.maktab.ui.ToolSwitch
import dev.hamzalabs.maktab.ui.words
import kotlinx.coroutines.launch

/** The icon and the name of what can be changed in this kind of document besides its text. */
fun studioTool(engine: EngineKind): Pair<Int, Int> = when (engine) {
    EngineKind.JADAWEL -> R.drawable.ic_fill to R.string.fill_tools
    EngineKind.SHARA2E7 -> R.drawable.ic_slides to R.string.slide_tools
    EngineKind.ROSOOM -> R.drawable.ic_layers to R.string.layer_tools
    EngineKind.WATHAEQ -> R.drawable.ic_form to R.string.form_tools
    EngineKind.NOSOS -> R.drawable.ic_text_kind to R.string.text_kind
}

/** Why a change was not made. Unlike a file, a change that is not supported is not damaged. */
@StringRes
fun refusal(error: MobileException): Int =
    if (error is MobileException.Unsupported) R.string.change_refused else words(ViewerModel.code(error))

/** What a part of the sheet can do: change the document, and say something below the title. */
internal class Studio(
    val model: ViewerModel,
    val say: (Int?) -> Unit,
    /** Runs the command, and then the block if it was done. */
    val act: (StudioCommand, () -> Unit) -> Unit,
)

@Composable
fun StudioSheet(model: ViewerModel, page: Int, onError: (MobileException) -> Unit, onClose: () -> Unit) = Sheet(onClose) {
    val scope = rememberCoroutineScope()
    var note by remember { mutableStateOf<Int?>(null) }

    fun attempt(work: suspend () -> Unit) {
        scope.launch {
            try {
                note = null
                work()
            } catch (error: MobileException) {
                note = refusal(error)
            }
        }
    }
    val studio = remember(model) {
        Studio(model, { note = it }) { command, done ->
            attempt {
                model.change(command)
                done()
            }
        }
    }
    Column(Modifier.imePadding().navigationBarsPadding().padding(horizontal = 16.dp).padding(bottom = 16.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
                stringResource(studioTool(model.info.engine).second),
                Modifier.weight(1f).padding(horizontal = 8.dp),
                style = MaterialTheme.typography.titleMedium,
            )
            ToolButton(R.drawable.ic_undo, R.string.undo_edit, enabled = model.history.canUndo) { attempt { model.undoEdit() } }
            ToolButton(R.drawable.ic_redo, R.string.redo_edit, enabled = model.history.canRedo) { attempt { model.redoEdit() } }
            ToolButton(R.drawable.ic_check, R.string.close, onClick = onClose)
        }
        note?.let {
            Text(
                stringResource(it),
                Modifier.padding(8.dp).testTag("studio-note").semantics { liveRegion = LiveRegionMode.Polite },
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                style = MaterialTheme.typography.bodyMedium,
            )
        }
        when (model.info.engine) {
            EngineKind.JADAWEL -> FillPart(studio, page)
            EngineKind.SHARA2E7 -> SlidePart(studio, page)
            EngineKind.ROSOOM -> LayerPart(studio, page)
            EngineKind.WATHAEQ -> FormPart(studio, onError)
            EngineKind.NOSOS -> Unit
        }
    }
}

// ---- Cells ----

@Composable
private fun FillPart(studio: Studio, sheet: Int) {
    var from by rememberSaveable { mutableStateOf("") }
    var to by rememberSaveable { mutableStateOf("") }

    fun fill(series: Boolean) {
        val command = CellRange.cell(to)?.let { CellRange.of(from)?.fill(sheet, it, series) }
        if (command == null) studio.say(R.string.fill_wrong)
        else studio.act(command) { studio.say(R.string.fill_done) }
    }
    val keyboard = KeyboardOptions(KeyboardCapitalization.Characters, autoCorrectEnabled = false, imeAction = ImeAction.Next)
    OutlinedTextField(
        from,
        { from = it.take(MOST_NAME) },
        Modifier.fillMaxWidth().testTag("fill-from"),
        label = { Text(stringResource(R.string.fill_from)) },
        singleLine = true,
        keyboardOptions = keyboard,
    )
    OutlinedTextField(
        to,
        { to = it.take(MOST_NAME) },
        Modifier.fillMaxWidth().padding(vertical = 8.dp).testTag("fill-to"),
        label = { Text(stringResource(R.string.fill_to)) },
        singleLine = true,
        keyboardOptions = keyboard.copy(imeAction = ImeAction.Done),
    )
    val ready = from.isNotBlank() && to.isNotBlank()
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Button({ fill(series = false) }, Modifier.testTag("fill-copy"), ready) { Text(stringResource(R.string.fill_copy)) }
        Button({ fill(series = true) }, Modifier.testTag("fill-series"), ready) { Text(stringResource(R.string.fill_series)) }
    }
}

// ---- Slides ----

@Composable
private fun SlidePart(studio: Studio, page: Int) {
    val model = studio.model
    val count = model.info.surfaces.size
    var wanted by rememberSaveable { mutableIntStateOf(page) }
    val slide = wanted.coerceIn(0, maxOf(0, count - 1))
    var chosen by remember(slide) { mutableStateOf<UInt?>(null) }
    var objects by remember(slide) { mutableStateOf<List<SlideObject>?>(null) }
    LaunchedEffect(slide, count, model.changes) {
        objects = try {
            model.withSession { it.slideObjects(slide.toUInt()) }
        } catch (_: MobileException) {
            emptyList()
        }
    }
    val at = slide.toUInt()
    // Seven things in a row are wider than a small phone, and wider again with large text.
    Row(
        Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).testTag("slide-tools"),
        Arrangement.SpaceBetween,
        Alignment.CenterVertically,
    ) {
        ToolButton(R.drawable.ic_previous, R.string.slide_previous, enabled = slide > 0) { wanted = slide - 1 }
        Text(stringResource(R.string.slide_now, "${slide + 1}", "$count"), Modifier.testTag("slide"))
        ToolButton(R.drawable.ic_next, R.string.slide_next, enabled = slide < count - 1) { wanted = slide + 1 }
        ToolButton(R.drawable.ic_earlier, R.string.slide_earlier, enabled = slide > 0) {
            studio.act(StudioCommand.MoveSlide(at, at - 1u)) { wanted = slide - 1 }
        }
        ToolButton(R.drawable.ic_later, R.string.slide_later, enabled = slide < count - 1) {
            studio.act(StudioCommand.MoveSlide(at, at + 1u)) { wanted = slide + 1 }
        }
        ToolButton(R.drawable.ic_copy, R.string.slide_copy) {
            studio.act(StudioCommand.DuplicateSlide(at)) { wanted = slide + 1 }
        }
        ToolButton(R.drawable.ic_delete, R.string.slide_delete, enabled = count > 1) {
            studio.act(StudioCommand.DeleteSlide(at)) { wanted = slide }
        }
    }
    HorizontalDivider()
    val listed = objects ?: return
    if (listed.isEmpty()) Text(stringResource(R.string.objects_empty), Modifier.padding(8.dp, 14.dp))
    listed.find { it.`object` == chosen }?.let { one ->
        // Big enough to be seen, small enough to be exact.
        val step = ((model.info.surfaces.getOrNull(slide)?.width ?: 960.0) / 48).toFloat()

        @Composable
        fun Nudge(@DrawableRes icon: Int, @StringRes name: Int, x: Float, y: Float, width: Float, height: Float) =
            ToolButton(
                icon,
                name,
                enabled = (width == 0f || one.width + width >= step) && (height == 0f || one.height + height >= step),
            ) {
                studio.act(
                    StudioCommand.PlaceObject(at, one.`object`, one.x + x, one.y + y, one.width + width, one.height + height),
                ) {}
            }
        Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).testTag("nudges")) {
            Nudge(R.drawable.ic_move_left, R.string.object_left, -step, 0f, 0f, 0f)
            Nudge(R.drawable.ic_move_right, R.string.object_right, step, 0f, 0f, 0f)
            Nudge(R.drawable.ic_move_up, R.string.object_up, 0f, -step, 0f, 0f)
            Nudge(R.drawable.ic_move_down, R.string.object_down, 0f, step, 0f, 0f)
            Nudge(R.drawable.ic_wider, R.string.object_wider, 0f, 0f, step, 0f)
            Nudge(R.drawable.ic_narrower, R.string.object_narrower, 0f, 0f, -step, 0f)
            Nudge(R.drawable.ic_taller, R.string.object_taller, 0f, 0f, 0f, step)
            Nudge(R.drawable.ic_shorter, R.string.object_shorter, 0f, 0f, 0f, -step)
        }
    }
    LazyColumn {
        itemsIndexed(listed) { _, one ->
            val on = one.`object` == chosen
            Row(
                Modifier.fillMaxWidth().clickable { chosen = if (on) null else one.`object` }.padding(8.dp, 14.dp).testTag("object"),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    stringResource(kindName(one.kind)),
                    Modifier.padding(end = 12.dp),
                    color = if (on) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Text(one.text, Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            HorizontalDivider()
        }
    }
}

@StringRes
private fun kindName(kind: ObjectKind): Int = when (kind) {
    ObjectKind.SHAPE -> R.string.object_shape
    ObjectKind.TABLE -> R.string.object_table
    ObjectKind.PICTURE -> R.string.object_picture
    ObjectKind.CHART -> R.string.object_chart
    ObjectKind.OTHER -> R.string.object_other
}

// ---- Layers ----

@Composable
private fun LayerPart(studio: Studio, page: Int) {
    val model = studio.model
    val at = page.toUInt()
    var layers by remember { mutableStateOf<List<LayerInfo>>(emptyList()) }
    var name by rememberSaveable { mutableStateOf("") }
    var ways by remember { mutableStateOf(false) }
    LaunchedEffect(page, model.changes) {
        layers = try {
            model.withSession { it.layers(at) }
        } catch (_: MobileException) {
            emptyList()
        }
    }

    fun add() = studio.act(StudioCommand.AddLayer(at, name.trim())) { name = "" }
    Row(verticalAlignment = Alignment.CenterVertically) {
        OutlinedTextField(
            name,
            { name = it.take(MOST_NAME) },
            Modifier.weight(1f).testTag("layer-name"),
            label = { Text(stringResource(R.string.layer_name)) },
            singleLine = true,
            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
            keyboardActions = KeyboardActions(onDone = { if (name.isNotBlank()) add() }),
        )
        ToolButton(R.drawable.ic_add, R.string.layer_add, Modifier.testTag("layer-add"), name.isNotBlank(), ::add)
        Box {
            ToolButton(R.drawable.ic_arrange, R.string.arrange, Modifier.testTag("arrange")) { ways = true }
            DropdownMenu(ways, { ways = false }) {
                for (way in ArrangeWay.entries) {
                    DropdownMenuItem(
                        text = { Text(stringResource(wayName(way))) },
                        onClick = {
                            ways = false
                            studio.act(StudioCommand.ArrangeShapes(at, way)) {}
                        },
                    )
                }
            }
        }
    }
    LazyColumn {
        itemsIndexed(layers) { index, layer ->
            fun change(hidden: Boolean, locked: Boolean) =
                studio.act(StudioCommand.ChangeLayer(at, index.toUInt(), layer.name, hidden, locked)) {}
            Row(Modifier.fillMaxWidth().padding(vertical = 4.dp).testTag("layer"), verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f).padding(horizontal = 8.dp)) {
                    Text(
                        layer.name.ifEmpty { stringResource(R.string.layer_first, "${index + 1}") },
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        stringResource(R.string.layer_items, "${layer.items}"),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        style = MaterialTheme.typography.bodySmall,
                    )
                }
                ToolSwitch(
                    if (layer.hidden) R.drawable.ic_hidden else R.drawable.ic_shown,
                    if (layer.hidden) R.string.layer_show else R.string.layer_hide,
                    layer.hidden,
                ) { change(it, layer.locked) }
                ToolSwitch(
                    if (layer.locked) R.drawable.ic_locked else R.drawable.ic_unlocked,
                    if (layer.locked) R.string.layer_unlock else R.string.layer_lock,
                    layer.locked,
                ) { change(layer.hidden, it) }
            }
            HorizontalDivider()
        }
    }
}

@StringRes
private fun wayName(way: ArrangeWay): Int = when (way) {
    ArrangeWay.TOP_DOWN -> R.string.arrange_top_down
    ArrangeWay.LEFT_TO_RIGHT -> R.string.arrange_left_to_right
    ArrangeWay.RIGHT_TO_LEFT -> R.string.arrange_right_to_left
    ArrangeWay.TREE -> R.string.arrange_tree
    ArrangeWay.ORGANIZATION -> R.string.arrange_organization
    ArrangeWay.CIRCLE -> R.string.arrange_circle
    ArrangeWay.ORGANIC -> R.string.arrange_organic
    ArrangeWay.MIND_MAP -> R.string.arrange_mind_map
    ArrangeWay.COMPACT -> R.string.arrange_compact
}

/** Longest name that can be typed. In Arabic it stays inside the 128 bytes of the core. */
private const val MOST_NAME = 40
