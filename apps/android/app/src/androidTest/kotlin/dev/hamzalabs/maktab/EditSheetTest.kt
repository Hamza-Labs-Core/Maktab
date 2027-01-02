package dev.hamzalabs.maktab

import android.os.Looper
import androidx.activity.compose.setContent
import androidx.compose.ui.test.ComposeTimeoutException
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.lifecycle.ViewModelProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import dev.hamzalabs.maktab.core.generated.DocumentSource
import dev.hamzalabs.maktab.core.generated.EditBlock
import dev.hamzalabs.maktab.core.generated.EditTarget
import dev.hamzalabs.maktab.core.generated.EngineKind
import dev.hamzalabs.maktab.core.generated.MobileException
import dev.hamzalabs.maktab.core.generated.MobileSession
import dev.hamzalabs.maktab.core.generated.NoHandle
import dev.hamzalabs.maktab.core.generated.Viewport
import dev.hamzalabs.maktab.core.generated.outstandingLeases
import dev.hamzalabs.maktab.ui.Language
import dev.hamzalabs.maktab.ui.MaktabTheme
import dev.hamzalabs.maktab.ui.Speaking
import dev.hamzalabs.maktab.viewer.ViewerModel
import dev.hamzalabs.maktab.viewer.ViewerScreen
import dev.hamzalabs.maktab.viewer.loadEditBlocks
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/** The real screen over a real document whose blocks come late, not at all or with an error. */
@RunWith(AndroidJUnit4::class)
class EditSheetTest {
    @get:Rule
    val rule = createAndroidComposeRule<MainActivity>()

    @Test
    fun pagesAndRefusalsReachTheSheetOnMain() = runBlocking {
        val main = Looper.getMainLooper()
        assertNotSame(main, Looper.myLooper())
        val size = ViewerModel.BLOCKS.toInt()
        val offsets = mutableListOf<Int>()
        val outcomes = mutableListOf<String>()
        loadEditBlocks(
            read = { first ->
                offsets += first
                withContext(Dispatchers.IO) {
                    if (offsets.size > 1) throw MobileException.Stale()
                    List(size) { EditBlock(EditTarget.Paragraph(it.toUInt()), "", false) }
                }
            },
            onPage = {
                assertSame(main, Looper.myLooper())
                outcomes += "page"
            },
            onRefused = {
                assertSame(main, Looper.myLooper())
                outcomes += "refused"
            },
        )
        assertEquals(listOf(0, size), offsets)
        assertEquals(listOf("page", "refused"), outcomes)
    }

    @Test
    fun aLateLoadIsToldFromAnEmptyDocument() {
        val gate = CountDownLatch(1)
        try {
            show({ real, first, limit ->
                check(gate.await(120, TimeUnit.SECONDS))
                real.editBlocks(first, limit)
            }) { watch ->
                watch.tap()
                rule.waitUntil(60_000) { watch.look() == EditStage.LOADING }
                // The wait ends with its own failure as the cause, and says only how far it came.
                val late = assertThrows(AssertionError::class.java) { watch.awaitBlock(500) }
                assertTrue(late.cause is ComposeTimeoutException)
                assertTold(EditStage.LOADING, late)
                assertOnlyStatus("edit-loading")
                // The same sheet goes on, without a second touch.
                gate.countDown()
                watch.awaitBlock()
                assertOnlyStatus("edit-ready")
                rule.onNodeWithText("اختر فقرة أو خلية").assertIsDisplayed()
                rule.onAllNodesWithTag("block").onFirst().assertIsDisplayed()
            }
        } finally {
            gate.countDown()
        }
    }

    @Test
    fun aDocumentWithoutTextEndsTheWait() = show({ _, _, _ -> emptyList() }) { watch ->
        watch.tap()
        val empty = assertThrows(AssertionError::class.java) { watch.awaitBlock() }
        assertNull(empty.cause)
        assertTold(EditStage.EMPTY, empty)
        assertOnlyStatus("edit-empty")
        rule.onNodeWithText("لا يوجد هنا نص يمكن تعديله.").assertIsDisplayed()
    }

    @Test
    fun aRefusedLoadEndsTheWait() = show({ _, _, _ -> throw MobileException.Stale() }) { watch ->
        watch.tap()
        val refused = assertThrows(AssertionError::class.java) { watch.awaitBlock() }
        assertNull(refused.cause)
        assertTold(EditStage.REFUSED, refused)
        assertOnlyStatus("note")
    }

    // Check the screen independently of the order in which EditWatch reads the tags.
    private fun assertOnlyStatus(expected: String) {
        rule.onNodeWithTag(expected).assertIsDisplayed()
        for (tag in listOf("edit-loading", "edit-ready", "edit-empty", "note")) {
            if (tag != expected) rule.onNodeWithTag(tag).assertDoesNotExist()
        }
        if (expected != "edit-ready") rule.onNodeWithTag("block").assertDoesNotExist()
    }

    private fun assertTold(stage: EditStage, failure: AssertionError) {
        val told = failure.message.orEmpty()
        assertTrue("The context has an unexpected form", TOLD.matches(told))
        assertEquals(stage.name, told.substringAfter("stage=").substringBefore(' '))
    }

    private fun show(load: (MobileSession, UInt, UInt) -> List<EditBlock>, test: (EditWatch) -> Unit) {
        val core = ViewModelProvider(rule.activity)[AppModel::class.java].core
        val real = runBlocking { core.open(DocumentSource.Sample(EngineKind.NOSOS, true)) }
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)
        val viewer = rule.runOnUiThread { ViewerModel(core, LoadingSession(real, load), "", null, scope) }
        try {
            rule.runOnUiThread {
                rule.activity.setContent {
                    Speaking(Language.ARABIC) { MaktabTheme(false) { ViewerScreen(viewer, rule.activity) {} } }
                }
            }
            rule.waitUntil(60_000) { viewer.info.complete }
            test(EditWatch(rule) { viewer })
        } finally {
            rule.runOnUiThread {
                rule.activity.setContent {}
                viewer.close()
                scope.cancel()
            }
        }
        rule.waitUntil(60_000) { outstandingLeases() == 0uL }
    }

    private companion object {
        val TOLD = Regex(
            "Edit sheet: stage=[A-Z]+ seen=[A-Z>]+ looks=\\d+ blocks=\\d+ visible=\\d+ windows=\\d+ " +
                "button=(true|false) document=(true|false) failed=(true|false)",
        )
    }
}

/** [real] for everything that the screen asks before an edit, except for the blocks. */
private class LoadingSession(
    private val real: MobileSession,
    private val load: (MobileSession, UInt, UInt) -> List<EditBlock>,
) : MobileSession(NoHandle) {
    override fun id() = real.id()
    override fun info() = real.info()
    override fun requestViewport(viewport: Viewport) = real.requestViewport(viewport)
    override fun pollEvents(max: UInt, waitMs: UInt) = real.pollEvents(max, waitMs)
    override fun saveReport() = real.saveReport()
    override fun inkStrokes(surface: UInt) = real.inkStrokes(surface)
    override fun editBlocks(first: UInt, limit: UInt): List<EditBlock> {
        assertNotSame(Looper.getMainLooper(), Looper.myLooper())
        return load(real, first, limit)
    }
    override fun shutdown() = real.shutdown()
    override fun destroy() {
        real.destroy()
        super.destroy()
    }
}
