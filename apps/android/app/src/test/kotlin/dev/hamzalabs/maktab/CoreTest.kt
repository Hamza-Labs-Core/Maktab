package dev.hamzalabs.maktab

import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import dev.hamzalabs.maktab.auth.checkedHttpStatus
import dev.hamzalabs.maktab.core.generated.BoundaryCheck
import dev.hamzalabs.maktab.core.generated.CellArea
import dev.hamzalabs.maktab.core.generated.DocumentSource
import dev.hamzalabs.maktab.core.generated.EditRequest
import dev.hamzalabs.maktab.core.generated.EditTarget
import dev.hamzalabs.maktab.core.generated.EngineKind
import dev.hamzalabs.maktab.core.generated.FillWay
import dev.hamzalabs.maktab.core.generated.InkFitter
import dev.hamzalabs.maktab.core.generated.InkSample
import dev.hamzalabs.maktab.core.generated.MobileEvent
import dev.hamzalabs.maktab.core.generated.MobileException
import dev.hamzalabs.maktab.core.generated.MobileRuntime
import dev.hamzalabs.maktab.core.generated.MobileSession
import dev.hamzalabs.maktab.core.generated.RuntimeConfig
import dev.hamzalabs.maktab.core.generated.SignInAttempt
import dev.hamzalabs.maktab.core.generated.SignatureState
import dev.hamzalabs.maktab.core.generated.StudioCommand
import dev.hamzalabs.maktab.core.generated.StudioReceipt
import dev.hamzalabs.maktab.core.generated.TextAlign
import dev.hamzalabs.maktab.core.generated.TextStyle
import dev.hamzalabs.maktab.core.generated.Viewport
import dev.hamzalabs.maktab.core.generated.checkTextBoundary
import dev.hamzalabs.maktab.core.generated.outstandingLeases
import dev.hamzalabs.maktab.core.generated.pixelAbiVersion
import dev.hamzalabs.maktab.viewer.SyncBackoff
import dev.hamzalabs.maktab.viewer.TextInput
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.util.UUID

/** The generated bindings against the real core, built for the machine that runs the test. */
class CoreTest {
    @get:Rule
    val folder = TemporaryFolder()
    private lateinit var runtime: MobileRuntime

    @Before
    fun open() {
        assumeTrue("MAKTAB_HOST_LIBRARY is not set", System.getProperty("jna.library.path") != null)
        runtime = MobileRuntime(
            RuntimeConfig(
                stagingDir = folder.newFolder("staging").path,
                stateDir = folder.newFolder("state").path,
                deviceKey = ByteArray(32) { 7 },
                lowMemory = true,
                region = "me-ksa",
                accountId = null,
                trustListKey = null,
            ),
        )
    }

    @After
    fun close() {
        if (::runtime.isInitialized) runtime.shutdown()
    }

    private fun sample(engine: EngineKind, arabic: Boolean): MobileSession =
        runtime.openDocument(DocumentSource.Sample(engine, arabic), null)

    @Test
    fun everyEngineDrawsItsSampleInBothLanguages() {
        assertEquals(1u, pixelAbiVersion())
        for (engine in EngineKind.entries) for (arabic in listOf(false, true)) {
            val session = sample(engine, arabic)
            val info = session.info()
            assertEquals(engine, info.engine)
            val plan = session.requestViewport(Viewport(0u, 1_000u, 0u, 0u, 256u, 256u, 1u, false, emptyList()))
            assertTrue(plan.tiles.isNotEmpty())
            val ready = generateSequence { session.pollEvents(16u, 1_000u) }.take(60).flatten()
                .filterIsInstance<MobileEvent.TileReady>().first()
            assertTrue(plan.tiles.any { it.tile == ready.tile })
            assertEquals(1uL, ready.generation)
            session.shutdown()
            assertThrows(MobileException::class.java) { session.editBlocks(0u, 1u) }
        }
        assertEquals(0uL, outstandingLeases())
    }

    @Test
    fun caretsStandOnlyBetweenLetters() {
        // A letter with its mark, an emoji of two halves and a Latin letter.
        val text = "بَ😀A"
        assertEquals(BoundaryCheck.Valid(0u), checkTextBoundary(text, 0u))
        assertEquals(BoundaryCheck.GraphemeSplit, checkTextBoundary(text, 1u))
        assertEquals(BoundaryCheck.Valid(4u), checkTextBoundary(text, 2u))
        assertEquals(BoundaryCheck.SurrogateSplit, checkTextBoundary(text, 3u))
        assertEquals(BoundaryCheck.Valid(8u), checkTextBoundary(text, 4u))
        assertEquals(BoundaryCheck.Valid(9u), checkTextBoundary(text, 5u))
        assertEquals(BoundaryCheck.OutOfRange, checkTextBoundary(text, 6u))
    }

    @Test
    fun aWordIsSavedWhenTheKeyboardHasFinishedIt() {
        val input = TextInput("مرحبا")
        assertNull(input.typed(TextFieldValue("مرحبا بك", TextRange(8), TextRange(6, 8))))
        val (change, ime) = input.typed(TextFieldValue("مرحبا بك", TextRange(8)))!!
        assertTrue(ime)
        assertEquals(5u to 5u, change.startUtf16 to change.endUtf16)
        assertEquals(" بك", change.text)
        input.accepted("مرحبا بك")
        assertNull(input.pending())
        input.typed(TextFieldValue("مرحبا بكم"))
        input.refused()
        assertEquals("مرحبا بك", input.value.text)
    }

    @Test
    fun aMissingHttpStatusIsATransportFailure() {
        assertThrows(java.io.IOException::class.java) { checkedHttpStatus(-1) }
        assertEquals(401, checkedHttpStatus(401))
        assertEquals(200, checkedHttpStatus(200))
    }

    @Test
    fun liveFramesResetDelayButCannotHideRepeatedStaleCheckpoints() {
        val backoff = SyncBackoff()
        repeat(6) { backoff.retry() }
        assertEquals(30000L, backoff.pause)
        backoff.healthy()
        assertEquals(1000L, backoff.pause)
        repeat(5) { attempt ->
            backoff.healthy()
            backoff.recovery(2u, 7uL)
            assertEquals(attempt == 4, backoff.stalled())
        }
        backoff.recovery(2u, 8uL)
        assertTrue(!backoff.stalled())
        backoff.recovery(3u, 8uL)
        assertTrue(!backoff.stalled())
    }

    @Test
    fun offlineParagraphSurvivesCompactionAndResetAndIsEchoed() {
        val fields = java.io.File("../../../tests/fixtures/collab/mobile.txt").readLines()
            .associate { it.substringBefore(' ') to it.substringAfter(' ') }
        fun frame(name: String) = java.util.Base64.getUrlDecoder().decode(fields.getValue(name))
        val id = "03112334-0000-4000-8000-d28d968f8044"
        val session = runtime.openDocument(DocumentSource.Sample(EngineKind.NOSOS, false), id)
        val block = session.editBlocks(0u, 20u).first { it.text.length > 3 }
        session.applyEdit(EditRequest(block.target, session.info().revision, 0u, 0u, "offline ", false))
        val host = runtime.documentHost()
        for (epoch in 1..2) {
            session.syncConnect(host, 1uL)
            val step = session.syncReceive(frame(if (epoch == 1) "snapshot1" else "reset"), 2uL)
            val recovery = requireNotNull(step.recovery)
            assertEquals(epoch.toUInt(), recovery.epoch)
            val replies = recovery.queries.map {
                """{"snapshot":"${fields.getValue("snapshot2")}","receipts":[0]}""".toByteArray()
            }
            session.syncApplyCheckpoint(host, recovery.ticket, replies, frame("bytes"), 3uL)
            session.syncDisconnect()
            assertEquals(1u, session.saveReport()!!.outbox)
            assertEquals("offline " + block.text, session.editBlock(block.target).text)
            session.syncConnect(host, 4uL)
            val sent = session.syncReceive(frame("welcome$epoch"), 5uL).send
            assertEquals(2, sent.size)
            assertEquals(epoch, java.nio.ByteBuffer.wrap(sent.first()).getInt(24))
            if (epoch == 2) {
                // Turn the client OFFER into the server echo, adding lsn and actor in CBOR key order.
                val offer = sent.first()
                val at = String(offer, Charsets.ISO_8859_1).indexOf("ebytes")
                val echo = offer.copyOfRange(0, 37) + byteArrayOf(0x63, 108, 115, 110, 8) +
                    offer.copyOfRange(37, at) + "eactorP".toByteArray() + ByteArray(16) { 1 } +
                    offer.copyOfRange(at, offer.size)
                echo[36] = (echo[36] + 2).toByte()
                java.nio.ByteBuffer.wrap(echo).putInt(32, echo.size - 36)
                session.syncReceive(echo, 6uL)
                session.syncReceive(sent.last(), 7uL)
                assertTrue(session.saveReport()!!.synced)
                assertEquals("offline " + block.text, session.editBlock(block.target).text)
            }
            session.syncDisconnect()
        }
    }

    @Test
    fun anArabicEditIsKeptOnThePhone() {
        val session = sample(EngineKind.NOSOS, true)
        val block = session.editBlocks(0u, 20u).first { it.text.length > 3 }
        assertTrue(block.rtl)
        val edit = EditRequest(block.target, session.info().revision, 0u, 0u, "بَ😀", true)
        val receipt = session.applyEdit(edit)
        assertEquals("بَ😀" + block.text, receipt.block.text)
        assertEquals(4u, receipt.caretUtf16)
        assertTrue(receipt.save.outbox > 0u)
        assertTrue(!receipt.save.synced)
        // In the middle of the emoji.
        val torn = edit.copy(baseRevision = receipt.revision, startUtf16 = 3u, endUtf16 = 3u, text = "x")
        assertThrows(MobileException.Unsupported::class.java) { session.applyEdit(torn) }
    }

    @Test
    fun penStrokesAreKeptAndCanBeTakenBack() {
        val session = sample(EngineKind.WATHAEQ, true)
        val fitter = InkFitter(0.35f, 1.8f, 0x2B2A6Bu)
        fitter.append((0..40).map { InkSample(50f + it * 3, 60f + it % 7, 0.5f, 0f, it.toULong()) })
        val id = UUID.randomUUID().toString()
        session.commitInkStroke(0u, id, fitter.finish())
        assertEquals(listOf(id), session.inkStrokes(0u).map { it.id })
        assertEquals(SignatureState.UNSIGNED, session.verifySignatures(1_800_000_000u).state)
        session.undoInkStroke(id)
        assertTrue(session.inkStrokes(0u).isEmpty())
    }

    @Test
    fun saudiAccountsStayInTheirRegion() {
        assertEquals("me.maktab.hamzalabs.dev", runtime.documentHost())
        assertTrue(!runtime.isDocumentHost("maktab.hamzalabs.dev"))
        val attempt = SignInAttempt("me-ksa", "hamza-labs")
        assertEquals("https://me.maktab.hamzalabs.dev/app/auth/callback", attempt.redirectUri())
        assertNotNull(attempt.startRequest().body)
        assertThrows(MobileException::class.java) { attempt.acceptCallback("maktab://auth/callback?code=1", 1u) }
    }

    /** Do [command] on the document as it is now. */
    private fun MobileSession.change(command: StudioCommand): StudioReceipt {
        val receipt = applyStudio(command, info().revision)
        assertTrue(receipt.changed && receipt.history.canUndo)
        return receipt
    }

    @Test
    fun theLookOfAParagraphIsChangedAndTakenBack() {
        val session = sample(EngineKind.NOSOS, true)
        assertTrue(session.info().studio)
        val before = session.textLook(2u, 0u, 0u)
        assertTrue(before.rtl && !before.bold)
        session.change(StudioCommand.StyleText(2u, 0u, 0u, TextStyle.BOLD, true))
        session.change(StudioCommand.AlignText(2u, TextAlign.CENTER))
        val after = session.textLook(2u, 0u, 0u)
        assertTrue(after.bold)
        assertEquals(TextAlign.CENTER, after.align)
        session.undoEdit()
        assertTrue(!session.undoEdit().history.canUndo)
        assertEquals(before, session.textLook(2u, 0u, 0u))
        session.redoEdit()
        assertTrue(!session.redoEdit().history.canRedo)
        assertEquals(after, session.textLook(2u, 0u, 0u))
        assertThrows(MobileException.Stale::class.java) { session.redoEdit() }
    }

    @Test
    fun aSeriesGoesOnInTheCellsBelow() {
        val session = sample(EngineKind.JADAWEL, true)
        for ((row, text) in listOf(200u to "2", 201u to "4")) {
            val cell = EditTarget.Cell(0u, row, 1u)
            session.applyEdit(EditRequest(cell, session.info().revision, 0u, 0u, text, false))
        }
        session.change(StudioCommand.FillCells(CellArea(0u, 200u, 1u, 203u, 1u), FillWay.SeriesDown(2u)))
        assertEquals("8", session.editBlock(EditTarget.Cell(0u, 203u, 1u)).text)
        session.undoEdit()
        assertEquals("", session.editBlock(EditTarget.Cell(0u, 203u, 1u)).text)
    }

    @Test
    fun slidesAndLayersAreChanged() {
        val slides = sample(EngineKind.SHARA2E7, true)
        val count = slides.info().surfaces.size
        slides.change(StudioCommand.DuplicateSlide(0u))
        assertEquals(count + 1, slides.info().surfaces.size)
        val first = slides.slideObjects(0u).first { it.text.isEmpty() && it.width > 50f }
        val place = StudioCommand.PlaceObject(0u, first.`object`, first.x + 10f, first.y, first.width, first.height)
        slides.change(place)
        assertEquals(first.x + 10f, slides.slideObjects(0u).first { it.`object` == first.`object` }.x, 1f)

        val diagram = sample(EngineKind.ROSOOM, true)
        val layers = diagram.layers(0u)
        diagram.change(StudioCommand.AddLayer(0u, "مراجعة"))
        diagram.change(StudioCommand.ChangeLayer(0u, 0u, layers.first().name, true, false))
        assertEquals("مراجعة", diagram.layers(0u).last().name)
        assertTrue(diagram.layers(0u).first().hidden)
        diagram.undoEdit()
        diagram.undoEdit()
        assertEquals(layers, diagram.layers(0u))
    }

    @Test
    fun aDocumentTakesOnlyItsOwnChanges() {
        val agreement = sample(EngineKind.WATHAEQ, true)
        assertTrue(!agreement.info().studio)
        assertThrows(MobileException.Unsupported::class.java) { agreement.applyStudio(StudioCommand.ClearForm, 0u) }
        val letter = sample(EngineKind.NOSOS, true)
        assertThrows(MobileException.Unsupported::class.java) { letter.layers(0u) }
        val old = StudioCommand.DeleteSlide(0u)
        assertThrows(MobileException.Stale::class.java) { letter.applyStudio(old, 9u) }
    }
}
