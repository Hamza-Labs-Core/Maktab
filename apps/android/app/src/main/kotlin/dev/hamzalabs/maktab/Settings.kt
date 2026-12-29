package dev.hamzalabs.maktab

import android.content.Context
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.edit
import dev.hamzalabs.maktab.ui.Appearance
import dev.hamzalabs.maktab.ui.Language

/** What the person chose. Nothing here says anything about a document. */
class Settings(context: Context) {
    private val stored = context.getSharedPreferences("settings", Context.MODE_PRIVATE)

    private var languageState by mutableStateOf(Language.of(stored.getString("language", null)) ?: Language.ofPhone())
    private var appearanceState by mutableStateOf(
        Appearance.entries.find { it.name == stored.getString("appearance", null) } ?: Appearance.SYSTEM,
    )
    private var hideState by mutableStateOf(stored.getBoolean("hide", false))

    var language: Language
        get() = languageState
        set(value) {
            languageState = value
            stored.edit { putString("language", value.tag) }
        }

    var appearance: Appearance
        get() = appearanceState
        set(value) {
            appearanceState = value
            stored.edit { putString("appearance", value.name) }
        }

    /** Keep documents out of screenshots, recordings and the list of open apps. */
    var hideContent: Boolean
        get() = hideState
        set(value) {
            hideState = value
            stored.edit { putBoolean("hide", value) }
        }

    /** The home region that the account was made in. It decides where requests may go. */
    var region: String
        get() = stored.getString("region", null) ?: "me-ksa"
        set(value) = stored.edit { putString("region", value) }
}
