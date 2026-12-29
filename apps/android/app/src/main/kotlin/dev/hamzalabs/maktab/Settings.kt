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
    private val keys = dev.hamzalabs.maktab.core.DeviceKey(context)
    private val stored = context.getSharedPreferences("settings", Context.MODE_PRIVATE)

    private var homeRegion by mutableStateOf(stored.getString("region", null) ?: "me-ksa")

    fun session(): dev.hamzalabs.maktab.core.generated.NativeSession? = runCatching {
        val encoded = stored.getString("sealed", null) ?: return null
        val bytes = keys.openSession(region, android.util.Base64.decode(encoded, android.util.Base64.NO_WRAP))
        val buffer = java.nio.ByteBuffer.wrap(bytes)
        val issued = buffer.long.toULong()
        dev.hamzalabs.maktab.core.generated.nativeTokens(bytes.copyOfRange(8, bytes.size), issued)
    }.getOrNull()

    fun accountId(): String? = session()?.let {
        dev.hamzalabs.maktab.core.generated.sessionAccount(it.access, region)
    }

    fun saveSession(home: String, answer: ByteArray, issued: ULong) {
        val plain = java.nio.ByteBuffer.allocate(answer.size + 8).putLong(issued.toLong()).put(answer).array()
        val sealed = android.util.Base64.encodeToString(keys.sealSession(home, plain), android.util.Base64.NO_WRAP)
        if (!stored.edit().putString("region", home).putString("sealed", sealed).commit()) throw java.io.IOException()
        homeRegion = home
    }

    fun forget() = stored.edit(commit = true) { remove("sealed") }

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
        get() = homeRegion
        set(value) {
            homeRegion = value
            stored.edit { putString("region", value) }
        }
}
