package dev.hamzalabs.maktab.viewer

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.TextRange
import dev.hamzalabs.maktab.R
import dev.hamzalabs.maktab.core.generated.MobileException
import dev.hamzalabs.maktab.core.generated.StudioCommand
import dev.hamzalabs.maktab.core.generated.TextAlign
import dev.hamzalabs.maktab.core.generated.TextList
import dev.hamzalabs.maktab.core.generated.TextLook
import dev.hamzalabs.maktab.core.generated.TextStyle
import dev.hamzalabs.maktab.ui.ToolButton
import dev.hamzalabs.maktab.ui.ToolSwitch
import kotlinx.coroutines.launch

/**
 * The look of one paragraph. Bold and its like change the chosen letters, or all of them when none
 * is chosen. [ready] saves what is typed first, so both sides count the same letters.
 */
@Composable
fun LookBar(
    model: ViewerModel,
    block: UInt,
    chosen: TextRange,
    ready: suspend () -> Boolean,
    onChanged: suspend () -> Unit,
    onError: (MobileException) -> Unit,
) {
    val scope = rememberCoroutineScope()
    var look by remember { mutableStateOf<TextLook?>(null) }
    var kinds by remember { mutableStateOf(false) }
    val first = chosen.min.toUInt()
    val last = chosen.max.toUInt()
    LaunchedEffect(block, first, last, model.changes) {
        // While a word is typed the core has another text. The look stays as it was.
        try {
            look = model.withSession { it.textLook(block, first, last) }
        } catch (_: MobileException) {
        }
    }
    val now = look ?: return

    fun change(command: StudioCommand) {
        scope.launch {
            try {
                if (ready() && model.change(command)) onChanged()
            } catch (error: MobileException) {
                onError(error)
            }
        }
    }

    fun style(style: TextStyle): (Boolean) -> Unit = { change(StudioCommand.StyleText(block, first, last, style, it)) }

    Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).testTag("look")) {
        ToolSwitch(R.drawable.ic_bold, R.string.bold, now.bold, style(TextStyle.BOLD))
        ToolSwitch(R.drawable.ic_italic, R.string.italic, now.italic, style(TextStyle.ITALIC))
        ToolSwitch(R.drawable.ic_underline, R.string.underline, now.underline, style(TextStyle.UNDERLINE))
        ToolSwitch(R.drawable.ic_strike, R.string.strikethrough, now.strikethrough, style(TextStyle.STRIKETHROUGH))
        Box {
            ToolButton(R.drawable.ic_text_kind, R.string.text_kind) { kinds = true }
            DropdownMenu(kinds, { kinds = false }) {
                for (level in 0..6) {
                    DropdownMenuItem(
                        text = {
                            Text(
                                if (level == 0) stringResource(R.string.body_text)
                                else stringResource(R.string.heading_level, "$level"),
                            )
                        },
                        enabled = level != now.heading.toInt(),
                        onClick = {
                            kinds = false
                            change(StudioCommand.SetHeading(block, level.toUByte()))
                        },
                    )
                }
            }
        }
        for ((align, icon, name) in if (now.rtl) FROM_RIGHT else FROM_LEFT) {
            ToolSwitch(icon, name, now.align == align) { change(StudioCommand.AlignText(block, align)) }
        }
        ToolSwitch(R.drawable.ic_bulleted, R.string.bulleted_list, now.list == TextList.BULLETED) {
            change(StudioCommand.ListText(block, if (it) TextList.BULLETED else TextList.PLAIN))
        }
        ToolSwitch(R.drawable.ic_numbered, R.string.numbered_list, now.list == TextList.NUMBERED) {
            change(StudioCommand.ListText(block, if (it) TextList.NUMBERED else TextList.PLAIN))
        }
        ToolSwitch(R.drawable.ic_text_rtl, R.string.text_rtl, now.rtl) { change(StudioCommand.DirectText(block, true)) }
        ToolSwitch(R.drawable.ic_text_ltr, R.string.text_ltr, !now.rtl) { change(StudioCommand.DirectText(block, false)) }
    }
}

/** The start of a line is the side where its paragraph is read from, whatever the app speaks. */
private val FROM_LEFT = aligns(R.drawable.ic_align_start, R.drawable.ic_align_end)
private val FROM_RIGHT = aligns(R.drawable.ic_align_end, R.drawable.ic_align_start)

private fun aligns(start: Int, end: Int) = listOf(
    Triple(TextAlign.START, start, R.string.align_start),
    Triple(TextAlign.CENTER, R.drawable.ic_align_center, R.string.align_center),
    Triple(TextAlign.END, end, R.string.align_end),
    Triple(TextAlign.JUSTIFY, R.drawable.ic_align_justify, R.string.align_justify),
)
