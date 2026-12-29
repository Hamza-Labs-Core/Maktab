package dev.hamzalabs.maktab.ui

import android.content.Context
import android.content.res.Configuration
import android.view.ContextThemeWrapper
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.remember
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.unit.LayoutDirection
import dev.hamzalabs.maktab.R
import java.util.Locale

enum class Language(val tag: String, val rtl: Boolean) {
    ENGLISH("en", false),
    ARABIC("ar", true);

    val other get() = if (this == ENGLISH) ARABIC else ENGLISH
    val locale: Locale get() = Locale.forLanguageTag(tag)

    companion object {
        fun of(tag: String?): Language? = entries.find { it.tag == tag }

        /** What the phone speaks, or English. */
        fun ofPhone(): Language = of(Locale.getDefault().language) ?: ENGLISH
    }
}

/** This context with the words, numbers and direction of [language]. */
fun Context.speaking(language: Language): Context =
    // A wrapper and not a new context, so that the activity is still found behind it.
    ContextThemeWrapper(this, R.style.Theme_Maktab).apply {
        applyOverrideConfiguration(
            Configuration().apply {
                setLocale(language.locale)
                setLayoutDirection(language.locale)
            },
        )
    }

/** Everything in [content] speaks [language] at once, without starting the app again. */
@Composable
fun Speaking(language: Language, content: @Composable () -> Unit) {
    val base = LocalContext.current
    val phone = LocalConfiguration.current
    val context = remember(base, phone, language) { base.speaking(language) }
    CompositionLocalProvider(
        LocalContext provides context,
        LocalConfiguration provides context.resources.configuration,
        LocalLayoutDirection provides if (language.rtl) LayoutDirection.Rtl else LayoutDirection.Ltr,
        content = content,
    )
}
