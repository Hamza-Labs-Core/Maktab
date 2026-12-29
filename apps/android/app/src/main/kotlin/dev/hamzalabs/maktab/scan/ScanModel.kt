package dev.hamzalabs.maktab.scan

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Matrix
import android.net.Uri
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.FileProvider
import androidx.lifecycle.SavedStateHandle
import dev.hamzalabs.maktab.core.MaktabCore
import dev.hamzalabs.maktab.core.generated.FailureCode
import dev.hamzalabs.maktab.core.generated.MobileException
import dev.hamzalabs.maktab.core.generated.StagedFile
import dev.hamzalabs.maktab.viewer.ViewerModel
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File
import java.util.UUID

/** One picture that waits to become a page. The camera app wrote it into our cache. */
data class ScanPage(val name: String, val preview: Bitmap?)

/** Pictures in order, and the PDF that Rust writes from them one after the other. */
class ScanModel(private val core: MaktabCore, private val saved: SavedStateHandle, private val scope: CoroutineScope) {
    val pages = mutableStateListOf<ScanPage>()
    var working by mutableStateOf(false)
        private set
    /** The page that was refused, from 1. */
    var refused: Int? by mutableStateOf(null)
    var failure: FailureCode? by mutableStateOf(null)

    /** The process may end while the camera is open, and the pictures are still there after. */
    fun restore(context: Context) {
        if (pages.isNotEmpty()) return
        scope.launch {
            for (name in saved.get<ArrayList<String>>(PAGES).orEmpty()) add(context, name)
        }
    }

    /** A place for the next picture, which only the camera app may write. */
    fun next(context: Context): Uri {
        val name = UUID.randomUUID().toString()
        saved[NEXT] = name
        val file = file(context, name).also { it.parentFile?.mkdirs() }
        return FileProvider.getUriForFile(context, "${context.packageName}.pictures", file)
    }

    fun taken(context: Context, success: Boolean) {
        val name = saved.remove<String>(NEXT) ?: return
        if (!success) {
            file(context, name).delete()
            return
        }
        scope.launch {
            add(context, name)
            remember()
        }
    }

    private suspend fun add(context: Context, name: String) {
        val preview = withContext(Dispatchers.IO) { preview(file(context, name)) }
        pages += ScanPage(name, preview)
    }

    fun remove(context: Context, page: ScanPage) {
        pages -= page
        file(context, page.name).delete()
        remember()
    }

    /** Write the PDF. A damaged picture is named, and the others stay. */
    fun finish(context: Context, done: (StagedFile) -> Unit) {
        if (working || pages.isEmpty()) return
        working = true
        scope.launch {
            try {
                val names = pages.map { it.name }
                val file = withContext(Dispatchers.IO) { write(context, names) }
                if (file != null) {
                    clear(context)
                    done(file)
                }
            } catch (error: MobileException) {
                failure = ViewerModel.code(error)
            } finally {
                working = false
            }
        }
    }

    private suspend fun write(context: Context, names: List<String>): StagedFile? {
        val scan = core.runtime.beginScan()
        try {
            names.forEachIndexed { index, name ->
                val staged = core.stage(file(context, name))
                try {
                    scan.appendPage(staged)
                } catch (_: MobileException.Unsupported) {
                    withContext(Dispatchers.Main) { refused = index + 1 }
                    return null
                } finally {
                    core.discard(staged)
                }
            }
            return scan.finish()
        } finally {
            scan.cancel()
            scan.destroy()
        }
    }

    fun clear(context: Context) {
        pages.clear()
        saved.remove<ArrayList<String>>(PAGES)
        File(context.cacheDir, FOLDER).deleteRecursively()
    }

    private fun remember() {
        saved[PAGES] = ArrayList(pages.map { it.name })
    }

    private fun file(context: Context, name: String) = File(File(context.cacheDir, FOLDER), "$name.jpg")

    /** A small picture. The large one is never decoded in this process. */
    private fun preview(file: File): Bitmap? {
        val size = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(file.path, size)
        if (size.outWidth <= 0) return null
        val options = BitmapFactory.Options().apply {
            inSampleSize = Integer.highestOneBit(maxOf(1, maxOf(size.outWidth, size.outHeight) / PREVIEW))
            inPreferredConfig = Bitmap.Config.RGB_565
        }
        val small = BitmapFactory.decodeFile(file.path, options) ?: return null
        val turn = when (android.media.ExifInterface(file.path).getAttributeInt(android.media.ExifInterface.TAG_ORIENTATION, 1)) {
            android.media.ExifInterface.ORIENTATION_ROTATE_90 -> 90f
            android.media.ExifInterface.ORIENTATION_ROTATE_180 -> 180f
            android.media.ExifInterface.ORIENTATION_ROTATE_270 -> 270f
            else -> return small
        }
        return Bitmap.createBitmap(small, 0, 0, small.width, small.height, Matrix().apply { postRotate(turn) }, true)
    }

    private companion object {
        const val FOLDER = "pictures"
        const val PAGES = "scan.pages"
        const val NEXT = "scan.next"
        const val PREVIEW = 320
    }
}
