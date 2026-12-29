package dev.hamzalabs.maktab.ui

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Shapes
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

enum class Appearance { SYSTEM, LIGHT, DARK }

/** Whether the app is dark now, whatever the phone says. */
val LocalDark = staticCompositionLocalOf { false }

/** The home region of the account, which every approval names. */
val LocalRegion = staticCompositionLocalOf { "me-ksa" }

/** Cashmere: warm ivory by day, warm obsidian by night, royal purple for what can be done. */
private val Light = lightColorScheme(
    primary = Color(0xFF7C3AED),
    onPrimary = Color.White,
    primaryContainer = Color(0xFFEDE4FD),
    onPrimaryContainer = Color(0xFF3B1382),
    secondaryContainer = Color(0xFFEFE9E1),
    onSecondaryContainer = Color(0xFF2B2724),
    background = Color(0xFFFAF8F5),
    onBackground = Color(0xFF1F1B1A),
    surface = Color(0xFFFAF8F5),
    onSurface = Color(0xFF1F1B1A),
    onSurfaceVariant = Color(0xFF5B524D),
    surfaceContainerLowest = Color.White,
    surfaceContainerLow = Color(0xFFFFFDFB),
    surfaceContainer = Color(0xFFF3EFEA),
    surfaceContainerHigh = Color(0xFFEDE8E2),
    surfaceContainerHighest = Color(0xFFE7E1DA),
    outline = Color(0xFF85796F),
    outlineVariant = Color(0xFFDDD5CC),
    error = Color(0xFFB3261E),
    errorContainer = Color(0xFFFBE4E1),
    onErrorContainer = Color(0xFF6B120C),
)

// Purple as a fill keeps its strength. As text on obsidian it needs the lighter tone.
private val Dark = darkColorScheme(
    primary = Color(0xFFB79AF8),
    onPrimary = Color(0xFF25084F),
    primaryContainer = Color(0xFF7C3AED),
    onPrimaryContainer = Color.White,
    secondaryContainer = Color(0xFF332E30),
    onSecondaryContainer = Color(0xFFF1EBE8),
    background = Color(0xFF181617),
    onBackground = Color(0xFFF1EBE8),
    surface = Color(0xFF181617),
    onSurface = Color(0xFFF1EBE8),
    onSurfaceVariant = Color(0xFFC5BAB5),
    surfaceContainerLowest = Color(0xFF121011),
    surfaceContainerLow = Color(0xFF211E1F),
    surfaceContainer = Color(0xFF262324),
    surfaceContainerHigh = Color(0xFF302C2D),
    surfaceContainerHighest = Color(0xFF3A3537),
    outline = Color(0xFF9A8E89),
    outlineVariant = Color(0xFF443E40),
    error = Color(0xFFF2B8B5),
    errorContainer = Color(0xFF5C1914),
    onErrorContainer = Color(0xFFFBE4E1),
)

/** Without the extra space between letters, which pulls joined Arabic letters apart. */
private val Letters = Typography().run {
    fun TextStyle.joined() = copy(letterSpacing = 0.sp)
    copy(
        titleMedium = titleMedium.joined(),
        titleSmall = titleSmall.joined(),
        bodyLarge = bodyLarge.joined(),
        bodyMedium = bodyMedium.joined(),
        bodySmall = bodySmall.joined(),
        labelLarge = labelLarge.joined(),
        labelMedium = labelMedium.joined(),
        labelSmall = labelSmall.joined(),
    )
}

@Composable
fun isDark(appearance: Appearance): Boolean = when (appearance) {
    Appearance.SYSTEM -> isSystemInDarkTheme()
    Appearance.LIGHT -> false
    Appearance.DARK -> true
}

@Composable
fun MaktabTheme(dark: Boolean, content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = if (dark) Dark else Light,
        typography = Letters,
        shapes = Shapes(
            small = RoundedCornerShape(8.dp),
            medium = RoundedCornerShape(14.dp),
            large = RoundedCornerShape(20.dp),
        ),
    ) {
        CompositionLocalProvider(LocalDark provides dark, content = content)
    }
}
