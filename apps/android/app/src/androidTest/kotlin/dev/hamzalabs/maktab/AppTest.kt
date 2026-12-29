package dev.hamzalabs.maktab

import android.graphics.Bitmap
import android.graphics.Color
import android.os.Debug
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.hasScrollAction
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeUp
import androidx.compose.ui.test.swipeRight
import androidx.lifecycle.ViewModelProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import dev.hamzalabs.maktab.core.NativePixelBridge
import dev.hamzalabs.maktab.core.generated.DocumentSource
import dev.hamzalabs.maktab.core.generated.EngineKind
import dev.hamzalabs.maktab.core.generated.MobileEvent
import dev.hamzalabs.maktab.core.generated.Viewport
import dev.hamzalabs.maktab.core.generated.outstandingLeases
import dev.hamzalabs.maktab.ui.Appearance
import dev.hamzalabs.maktab.ui.Language
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File

/** The real app with the real core on a device. The pictures it takes are kept by CI. */
@RunWith(AndroidJUnit4::class)
class AppTest {
    @get:Rule
    val rule = createAndroidComposeRule<MainActivity>()

    private val model get() = ViewModelProvider(rule.activity)[AppModel::class.java]

    private val instrumentation = InstrumentationRegistry.getInstrumentation()

    /** Private to the app. `run-as` gets them out of a debug build. */
    private val folder = File(instrumentation.targetContext.filesDir, "pictures").apply { mkdirs() }

    private fun picture(name: String): Bitmap {
        rule.waitForIdle()
        Thread.sleep(400)
        val shot = instrumentation.uiAutomation.takeScreenshot()
        File(folder, "$name.png").outputStream().use { shot.compress(Bitmap.CompressFormat.PNG, 100, it) }
        return shot
    }

    private fun speak(language: Language, appearance: Appearance) {
        rule.runOnUiThread {
            model.settings.language = language
            model.settings.appearance = appearance
        }
        rule.waitUntil(60_000) { model.samples.size == 5 && model.samples.all { it.arabic == language.rtl } }
    }

    private fun open(engine: EngineKind) {
        rule.onNode(hasScrollAction()).performScrollToNode(hasTestTag("sample-${engine.name}"))
        rule.onNodeWithTag("sample-${engine.name}").performClick()
        rule.waitUntil(60_000) { model.viewer?.info?.complete == true }
        complete()
    }

    /** Wait until nothing that is seen is missing. */
    private fun complete() {
        var last = -1
        var still = 0
        rule.waitUntil(60_000) {
            val now = model.viewer?.frame ?: 0
            still = if (now == last && now > 0) still + 1 else 0
            last = now
            Thread.sleep(50)
            still > 12
        }
    }

    /** What the process needs now. The test itself is in it, too. */
    private fun note(name: String) {
        val now = Debug.MemoryInfo().also(Debug::getMemoryInfo)
        val parts = listOf("java-heap", "native-heap", "code", "graphics", "private-other", "system")
            .joinToString { "$it ${now.getMemoryStat("summary.$it").toInt() / 1024}" }
        File(folder, "memory.txt").appendText("$name: ${now.totalPss / 1024} MiB ($parts)\n")
    }

    private fun colours(shot: Bitmap): Int {
        val seen = HashSet<Int>()
        for (y in shot.height / 4 until shot.height * 3 / 4 step 5) {
            for (x in 0 until shot.width step 5) seen += shot.getPixel(x, y)
        }
        return seen.size
    }

    @Test
    fun everySampleOpensInBothLanguages() {
        for (language in Language.entries) {
            val look = if (language == Language.ARABIC) Appearance.DARK else Appearance.LIGHT
            speak(language, look)
            picture("home-${language.tag}")
            for (engine in EngineKind.entries) {
                open(engine)
                val shot = picture("${engine.name.lowercase()}-${language.tag}")
                assertTrue("$engine is empty", colours(shot) > 20)
                note("${engine.name.lowercase()}-${language.tag}")
                rule.runOnUiThread { model.goHome() }
                rule.waitForIdle()
            }
        }
        rule.waitUntil(60_000) { outstandingLeases() == 0uL }
    }

    @Test
    fun arabicTextIsEditedAndKept() {
        speak(Language.ARABIC, Appearance.LIGHT)
        open(EngineKind.NOSOS)
        rule.onNodeWithTag("edit").performClick()
        rule.waitUntil(60_000) { rule.onAllNodesWithTag("block").fetchSemanticsNodes().isNotEmpty() }
        // The sheet is a window of its own and still speaks the language of the app.
        rule.onNodeWithText("اختر فقرة أو خلية").assertIsDisplayed()
        picture("edit-blocks-ar")
        rule.onAllNodesWithTag("block").onFirst().performClick()
        rule.onNodeWithTag("editor").performTextInput("مرحبًا 😀 ")
        rule.waitUntil(60_000) { (model.viewer?.save?.outbox ?: 0u) > 0u }
        picture("editor-ar")
    }

    @Test
    fun aPenWritesAndTheStrokeIsKept() {
        speak(Language.ENGLISH, Appearance.LIGHT)
        open(EngineKind.WATHAEQ)
        rule.onNodeWithContentDescription("Pen").performClick()
        rule.onNodeWithTag("paper").performTouchInput { swipeRight(durationMillis = 300) }
        rule.waitUntil(60_000) { model.viewer?.strokes?.size == 1 && model.viewer?.save != null }
        picture("pen-en")
        rule.onNodeWithContentDescription("Undo").performClick()
        rule.waitUntil(60_000) { model.viewer?.strokes?.isEmpty() == true }
        rule.onNodeWithContentDescription("Pen").performClick()
        rule.onNodeWithTag("paper").performTouchInput { swipeUp() }
        complete()
        rule.onNodeWithTag("signature").performClick()
        picture("signatures-en")
    }

    @Test
    fun pixelsGoIntoABitmapOnce() = runBlocking<Unit> {
        val session = model.core.open(DocumentSource.Sample(EngineKind.WATHAEQ, false))
        val plan = session.requestViewport(Viewport(0u, 1_000u, 0u, 0u, 300u, 300u, 1u, false, emptyList()))
        var checked = 0
        while (checked < plan.tiles.size) {
            for (ready in session.pollEvents(16u, 1_000u).filterIsInstance<MobileEvent.TileReady>()) {
                val id = session.id().toLong()
                val ticket = ready.ticket.toLong()
                val size = ready.width.toInt() to ready.height.toInt()
                if (checked == 0) {
                    val wrong = Bitmap.createBitmap(size.first + 1, size.second, Bitmap.Config.ARGB_8888)
                    assertNotEquals(NativePixelBridge.OK, NativePixelBridge.nativeCopyTile(id, ticket, wrong))
                    assertEquals(Color.TRANSPARENT, wrong.getPixel(0, 0))
                } else {
                    val bitmap = Bitmap.createBitmap(size.first, size.second, Bitmap.Config.ARGB_8888)
                    assertEquals(NativePixelBridge.OK, NativePixelBridge.nativeCopyTile(id, ticket, bitmap))
                    assertEquals(255, Color.alpha(bitmap.getPixel(size.first - 1, size.second - 1)))
                }
                val again = Bitmap.createBitmap(size.first, size.second, Bitmap.Config.ARGB_8888)
                assertNotEquals(NativePixelBridge.OK, NativePixelBridge.nativeCopyTile(id, ticket, again))
                checked++
            }
        }
        session.shutdown()
        assertEquals(0uL, outstandingLeases())
    }
}
