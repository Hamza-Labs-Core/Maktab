package dev.hamzalabs.maktab.viewer

import android.graphics.Bitmap
import android.net.Uri
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.graphics.createBitmap
import dev.hamzalabs.maktab.core.MaktabCore
import dev.hamzalabs.maktab.core.NativePixelBridge
import dev.hamzalabs.maktab.core.generated.DocumentInfo
import dev.hamzalabs.maktab.core.generated.EditBlock
import dev.hamzalabs.maktab.core.generated.EditHistory
import dev.hamzalabs.maktab.core.generated.EditRequest
import dev.hamzalabs.maktab.core.generated.EngineKind
import dev.hamzalabs.maktab.core.generated.FailureCode
import dev.hamzalabs.maktab.core.generated.InkStroke
import dev.hamzalabs.maktab.core.generated.MobileEvent
import dev.hamzalabs.maktab.core.generated.MobileException
import dev.hamzalabs.maktab.core.generated.MobileSession
import dev.hamzalabs.maktab.core.generated.PlacedStroke
import dev.hamzalabs.maktab.core.generated.PlannedTile
import dev.hamzalabs.maktab.core.generated.SaveReport
import dev.hamzalabs.maktab.core.generated.SignatureSummary
import dev.hamzalabs.maktab.core.generated.StudioCommand
import dev.hamzalabs.maktab.core.generated.StudioReceipt
import dev.hamzalabs.maktab.core.generated.TextChange
import dev.hamzalabs.maktab.core.generated.TileKey
import dev.hamzalabs.maktab.core.generated.Viewport
import java.util.UUID
import java.util.concurrent.Executors
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExecutorCoroutineDispatcher
import kotlinx.coroutines.Job
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.job
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

/** What the view shows now: a zoom and the visible part of each page, the middle one first. */
data class Wish(val zoomMilli: Int, val regions: List<PageRegion>)

/**
 * One open document. Rust draws, this class asks for the tiles of the view, copies them into
 * bitmaps and keeps those the screen needs. Everything a view reads is on the main thread.
 */
class ViewerModel(
    private val core: MaktabCore,
    private val session: MobileSession,
    val title: String,
    /** The staged copy behind it, which goes when the document is closed. */
    private val staged: String?,
    parent: CoroutineScope,
    val shared: dev.hamzalabs.maktab.auth.SharedDocument? = null,
    val account: dev.hamzalabs.maktab.auth.SignIn? = null,
) {
    private val sync = if (shared != null && account != null) parent.launch(Dispatchers.IO) {
        syncDocument(account, shared.id, session)
    } else null

    private val loop: ExecutorCoroutineDispatcher =
        Executors.newSingleThreadExecutor { Thread(it, "maktab-tiles") }.asCoroutineDispatcher()
    private val scope = CoroutineScope(parent.coroutineContext + Job(parent.coroutineContext.job))
    private val wishes = MutableStateFlow<Wish?>(null)

    /** Strokes reach the core one after the other. It must know one before it can take it back. */
    private val inking = Mutex()

    /** Strokes that the core does not know yet. */
    private val unsaved = mutableSetOf<String>()

    /** Goes up with every change, so the tiles of it are not waited for. */
    private val stirred = MutableStateFlow(0)

    val tiles = TileStore<Bitmap>(SURFACE_BYTES) { it.recycle() }
    var info: DocumentInfo by mutableStateOf(session.info())
        private set
    /** Goes up with every picture, so the canvas draws again. */
    var frame by mutableIntStateOf(0)
        private set
    var failure: FailureCode? by mutableStateOf(null)
        private set
    var save: SaveReport? by mutableStateOf(null)
        private set
    var signatures: SignatureSummary? by mutableStateOf(null)
        private set
    var strokes: List<PlacedStroke> by mutableStateOf(emptyList())
        private set
    /** What can be taken back, and done again. */
    var history: EditHistory by mutableStateOf(EditHistory(canUndo = false, canRedo = false))
        private set
    /** Goes up with every change that was made here, so a sheet reads the document again. */
    var changes by mutableIntStateOf(0)
        private set

    init {
        scope.launch {
            runCatching { io { session.saveReport() } }.onSuccess { save = it }
            loadStrokes()
            if (info.engine == EngineKind.WATHAEQ) {
                signatures = runCatching { io { session.verifySignatures(now()) } }.getOrNull()
            }
        }
    }

    private val following = scope.launch(loop) { followView() }

    fun show(wish: Wish) {
        wishes.value = wish
    }

    // ---- Tiles, on their own thread ----

    private suspend fun followView() {
        var current: Wish? = null
        var generation = 0uL
        val failed = mutableSetOf<TileKey>()
        while (scope.isActive) {
            val wish = wishes.value
            val seen = stirred.value
            if (wish != current) {
                current = wish
                generation++
                failed.clear()
            }
            try {
                val plan = wish?.let { ask(it, generation, failed) }
                val events = session.pollEvents(16u, if (plan != null) 40u else 0u)
                for (event in events) take(event, plan.orEmpty(), wish, failed)
                if (plan == null && events.isEmpty()) {
                    val rest = if (info.complete) 1_000L else 120L
                    withTimeoutOrNull(rest) {
                        combine(wishes, stirred) { next, stir -> next != current || stir != seen }.first { it }
                    }
                }
            } catch (_: MobileException.Stale) {
                // The page is gone, or the view is of the time before an edit.
                val now = session.info()
                withContext(Dispatchers.Main) { info = now }
                current = null
            } catch (_: MobileException.Cancelled) {
                return
            } catch (error: MobileException) {
                withContext(Dispatchers.Main) { failure = code(error) }
                return
            }
        }
    }

    /** Ask for the first page that misses tiles. Null when nothing is missing. */
    private suspend fun ask(wish: Wish, generation: ULong, failed: Set<TileKey>): Map<TileKey, PlannedTile>? {
        val zoom = wish.zoomMilli.toUInt()
        for (region in wish.regions) {
            val surface = region.page.toUInt()
            val held = withContext(Dispatchers.Main) { tiles.held(surface, zoom) } + failed
            val plan = session.requestViewport(
                Viewport(
                    surface = surface,
                    zoomMilli = zoom,
                    x = region.x.toUInt(),
                    y = region.y.toUInt(),
                    width = region.width.toUInt(),
                    height = region.height.toUInt(),
                    generation = generation,
                    prefetch = false,
                    held = held,
                ),
            )
            if (plan.tiles.any { it.tile !in held }) return plan.tiles.associateBy { it.tile }
            withContext(Dispatchers.Main) { tiles.settle(surface, zoom) }
        }
        return null
    }

    private suspend fun take(
        event: MobileEvent,
        plan: Map<TileKey, PlannedTile>,
        wish: Wish?,
        failed: MutableSet<TileKey>,
    ) {
        when (event) {
            is MobileEvent.TileReady -> {
                val bitmap = copy(event)
                if (bitmap == null) {
                    failed += event.tile
                    return
                }
                val place = plan[event.tile]
                if (place == null) {
                    // A tile of the view before.
                    bitmap.recycle()
                    return
                }
                withContext(Dispatchers.Main) {
                    val needed = plan.keys + wish?.regions.orEmpty().flatMap {
                        tiles.held(it.page.toUInt(), event.tile.zoomMilli)
                    }
                    tiles.put(place, bitmap, bitmap.allocationByteCount.toLong(), needed)
                    frame++
                }
            }
            is MobileEvent.TileFailed -> when (event.error) {
                FailureCode.CANCELLED, FailureCode.STALE -> Unit
                else -> failed += event.tile
            }
            is MobileEvent.DocumentChanged -> {
                val now = session.info()
                withContext(Dispatchers.Main) {
                    info = now
                    if (event.redraw) tiles.clear()
                    frame++
                }
            }
        }
    }

    private fun copy(ready: MobileEvent.TileReady): Bitmap? {
        val bitmap = try {
            createBitmap(ready.width.toInt(), ready.height.toInt())
        } catch (_: OutOfMemoryError) {
            // The ticket must still be spent. A bitmap of the wrong size does that.
            createBitmap(1, 1)
        }
        val status = NativePixelBridge.nativeCopyTile(session.id().toLong(), ready.ticket.toLong(), bitmap)
        if (status == NativePixelBridge.OK) return bitmap
        bitmap.recycle()
        return null
    }

    // ---- Text ----

    suspend fun blocks(first: Int): List<EditBlock> = io { session.editBlocks(first.toUInt(), BLOCKS) }

    /** Save one edit. The answer has the text as the document keeps it. */
    suspend fun edit(block: EditBlock, change: TextChange, ime: Boolean): EditBlock {
        val request = EditRequest(
            target = block.target,
            baseRevision = session.info().revision,
            startUtf16 = change.startUtf16,
            endUtf16 = change.endUtf16,
            text = change.text,
            ime = ime,
        )
        val (receipt, after) = io { session.applyEdit(request) to session.editHistory() }
        save = receipt.save
        history = after
        changed()
        return receipt.block
    }

    // ---- Everything else that can be changed ----

    /** Do [command] on the document as it is now. False when it changes nothing. */
    suspend fun change(command: StudioCommand): Boolean =
        receive { session.applyStudio(command, session.info().revision) }

    /** The same for a sheet that is closing and cannot wait. */
    fun changeLater(command: StudioCommand, refused: (MobileException) -> Unit) {
        scope.launch {
            try {
                change(command)
            } catch (error: MobileException) {
                refused(error)
            }
        }
    }

    suspend fun undoEdit(): Boolean = receive { session.undoEdit() }

    suspend fun redoEdit(): Boolean = receive { session.redoEdit() }

    private suspend fun receive(work: () -> StudioReceipt): Boolean = inking.withLock {
        val receipt = try {
            io(work)
        } catch (error: MobileException) {
            // It may have forgotten what can be taken back.
            runCatching { io { session.editHistory() } }.onSuccess { history = it }
            throw error
        }
        save = receipt.save
        history = receipt.history
        // Strokes go with their slides.
        if (receipt.changed && info.engine == EngineKind.SHARA2E7) {
            runCatching { io { knownStrokes() } }.onSuccess { kept ->
                strokes = kept + strokes.filter { it.id in unsaved }
            }
        }
        if (receipt.changed) changed()
        receipt.changed
    }

    private fun changed() {
        changes++
        stirred.update { it + 1 }
    }

    // ---- Pen ----

    fun keep(page: Int, stroke: InkStroke, refused: (MobileException) -> Unit) {
        val id = UUID.randomUUID().toString()
        // It stays on the screen while it is written down.
        strokes = strokes + PlacedStroke(id, page.toUInt(), stroke)
        unsaved += id
        scope.launch {
            try {
                inking.withLock { save = io { session.commitInkStroke(page.toUInt(), id, stroke) } }
            } catch (error: MobileException) {
                strokes = strokes.filter { it.id != id }
                refused(error)
            } finally {
                unsaved -= id
            }
        }
    }

    fun undoStroke() {
        val last = strokes.lastOrNull() ?: return
        scope.launch {
            runCatching { inking.withLock { io { session.undoInkStroke(last.id) } } }.onSuccess {
                save = it
                strokes = strokes.filter { stroke -> stroke.id != last.id }
            }
        }
    }

    private suspend fun loadStrokes() {
        runCatching { io { knownStrokes() } }
            .onSuccess { kept ->
                // Somebody may already have written meanwhile.
                strokes = kept + strokes.filter { new -> kept.none { it.id == new.id } }
            }
    }

    private fun knownStrokes(): List<PlacedStroke> =
        session.info().surfaces.indices.flatMap { session.inkStrokes(it.toUInt()) }

    // ---- Files and approvals ----

    /** Write a copy to [uri]. Returns how many pen strokes this kind of file could not hold. */
    suspend fun export(uri: Uri, suffix: String = info.fileExtension): Int {
        val file = io { session.exportAs(suffix) }
        core.deliver(file, uri)
        return file.inkLeftOut.toInt()
    }

    suspend fun <T> withSession(work: (MobileSession) -> T): T = io { work(session) }

    /** Everything goes once the last call into Rust has come back. */
    fun close() {
        sync?.cancel()
        scope.cancel()
        CoroutineScope(Dispatchers.IO).launch {
            sync?.join()
            following.join()
            loop.close()
            session.shutdown()
            session.destroy()
            staged?.let(core::discard)
            withContext(Dispatchers.Main) { tiles.clear() }
        }
    }

    private suspend fun <T> io(work: () -> T): T = withContext(Dispatchers.IO) { work() }

    companion object {
        /** The share of the 180 MiB that belongs to bitmaps. */
        const val SURFACE_BYTES = 24L * 1024 * 1024
        const val BLOCKS = 60u

        fun now(): ULong = (System.currentTimeMillis() / 1000).toULong()

        fun code(error: MobileException): FailureCode = when (error) {
            is MobileException.Unsupported -> FailureCode.UNSUPPORTED
            is MobileException.PermissionLost -> FailureCode.PERMISSION_LOST
            is MobileException.BudgetExceeded -> FailureCode.BUDGET_EXCEEDED
            is MobileException.Partial -> FailureCode.PARTIAL
            is MobileException.Stale -> FailureCode.STALE
            is MobileException.Cancelled -> FailureCode.CANCELLED
            is MobileException.KeyLocked -> FailureCode.KEY_LOCKED
            is MobileException.Offline -> FailureCode.OFFLINE
            is MobileException.Internal -> FailureCode.INTERNAL
        }
    }
}
