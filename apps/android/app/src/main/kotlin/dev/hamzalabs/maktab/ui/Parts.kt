package dev.hamzalabs.maktab.ui

import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconToggleButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.PlainTooltip
import androidx.compose.material3.Text
import androidx.compose.material3.TooltipBox
import androidx.compose.material3.TooltipDefaults
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.material3.rememberTooltipState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import dev.hamzalabs.maktab.R
import dev.hamzalabs.maktab.core.generated.EngineKind
import dev.hamzalabs.maktab.core.generated.FailureCode

/** The name of a button, for a long press, a mouse and a screen reader. */
@Composable
private fun Named(@StringRes name: Int, content: @Composable () -> Unit) {
    // Read here. The tooltip is a window of its own and would speak the language of the phone.
    val said = stringResource(name)
    TooltipBox(
        positionProvider = TooltipDefaults.rememberPlainTooltipPositionProvider(),
        tooltip = { PlainTooltip { Text(said) } },
        state = rememberTooltipState(),
        content = content,
    )
}

/**
 * A sheet from below, in the language of the app. It is a window of its own, and those begin
 * with the language of the phone. [whole] opens it at its full height.
 */
@Composable
fun Sheet(onClose: () -> Unit, whole: Boolean = false, content: @Composable ColumnScope.() -> Unit) {
    val context = LocalContext.current
    val configuration = LocalConfiguration.current
    val direction = LocalLayoutDirection.current
    ModalBottomSheet(onClose, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = whole)) {
        CompositionLocalProvider(
            LocalContext provides context,
            LocalConfiguration provides configuration,
            LocalLayoutDirection provides direction,
        ) { content() }
    }
}

@Composable
fun ToolButton(
    @DrawableRes icon: Int,
    @StringRes name: Int,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    onClick: () -> Unit,
) = Named(name) {
    IconButton(onClick, modifier, enabled) { Icon(painterResource(icon), stringResource(name)) }
}

@Composable
fun ToolSwitch(@DrawableRes icon: Int, @StringRes name: Int, on: Boolean, onChange: (Boolean) -> Unit) = Named(name) {
    IconToggleButton(
        checked = on,
        onCheckedChange = onChange,
        colors = IconButtonDefaults.iconToggleButtonColors(
            checkedContainerColor = MaterialTheme.colorScheme.primaryContainer,
            checkedContentColor = MaterialTheme.colorScheme.onPrimaryContainer,
        ),
    ) { Icon(painterResource(icon), stringResource(name)) }
}

@DrawableRes
fun mark(engine: EngineKind): Int = when (engine) {
    EngineKind.WATHAEQ -> R.drawable.mark_wathaeq
    EngineKind.NOSOS -> R.drawable.mark_nosos
    EngineKind.JADAWEL -> R.drawable.mark_jadawel
    EngineKind.SHARA2E7 -> R.drawable.mark_shara2e7
    EngineKind.ROSOOM -> R.drawable.mark_rosoom
}

/** What went wrong, and what to do about it. */
@StringRes
fun words(failure: FailureCode): Int = when (failure) {
    FailureCode.UNSUPPORTED, FailureCode.PARTIAL -> R.string.error_unsupported
    FailureCode.PERMISSION_LOST -> R.string.error_permission
    FailureCode.BUDGET_EXCEEDED -> R.string.error_budget
    FailureCode.KEY_LOCKED -> R.string.error_key
    FailureCode.STALE, FailureCode.CANCELLED -> R.string.error_stale
    FailureCode.OFFLINE -> R.string.error_offline
    FailureCode.INTERNAL -> R.string.error_internal
}
