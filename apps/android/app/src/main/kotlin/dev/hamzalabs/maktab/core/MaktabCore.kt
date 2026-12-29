package dev.hamzalabs.maktab.core

import android.app.ActivityManager
import android.content.ComponentCallbacks2
import android.content.ContentResolver
import android.content.Context
import android.net.Uri
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import androidx.core.content.getSystemService
import dev.hamzalabs.maktab.core.generated.DocumentSource
import dev.hamzalabs.maktab.core.generated.MobileException
import dev.hamzalabs.maktab.core.generated.MobileRuntime
import dev.hamzalabs.maktab.core.generated.MobileSession
import dev.hamzalabs.maktab.core.generated.RuntimeConfig
import dev.hamzalabs.maktab.core.generated.StagedFile
import dev.hamzalabs.maktab.core.generated.TrimLevel
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File
import java.io.FileNotFoundException
import java.io.IOException

/** The Rust core of this process, and the files that go in and out of it. */
class MaktabCore(private val context: Context, region: String) {
    // AppModel supplies the restored ID before the first IO operation. Lazy initialization
    // serializes cleanup with new writes and runs only once, even after a region change.
    @Volatile private var restoredId: String? = null
    private val staging by lazy {
        Staging(File(context.noBackupFilesDir, "staging")).also { it.sweepOrphans(restoredId) }
    }

    fun retainOnStartup(id: String?) {
        restoredId = id
    }

    private var starting = start(region)
    private fun start(region: String) = lazy {
        val memory = context.getSystemService<ActivityManager>()
        MobileRuntime(
            RuntimeConfig(
                stagingDir = staging.folder.path,
                stateDir = File(context.noBackupFilesDir, "state").path,
                deviceKey = DeviceKey(context).load(),
                lowMemory = memory == null || memory.isLowRamDevice || memory.memoryClass <= 192,
                region = region,
                accountId = dev.hamzalabs.maktab.Settings(context).accountId(),
                trustListKey = null,
            ),
        )
    }

    /** It opens files, so the first use must not be on the main thread. */
    val runtime: MobileRuntime get() = starting.value

    fun account(home: String, id: String?) {
        if (!starting.isInitialized() || runtime.documentHost() != java.net.URL(dev.hamzalabs.maktab.core.generated.regionalOrigin(home)).host) {
            if (starting.isInitialized()) runtime.shutdown()
            starting = start(home)
        } else runtime.selectAccount(id)
    }

    suspend fun stageText(text: CharSequence): String = withContext(Dispatchers.IO) {
        val id = runtime.newStagedName()
        try {
            staging.takeText(id, text)
        } catch (_: IOException) {
            throw MobileException.PermissionLost()
        }
        id
    }

    suspend fun stageBytes(bytes: ByteArray): String = withContext(Dispatchers.IO) {
        val id = runtime.newStagedName()
        staging.take(id, bytes.inputStream())
        id
    }

    suspend fun open(source: DocumentSource, id: String? = null): MobileSession =
        withContext(Dispatchers.IO) { runtime.openDocument(source, id) }

    /** Copy what another app or the file picker offers, and return the name of the copy. */
    suspend fun stage(uri: Uri): String = withContext(Dispatchers.IO) {
        // A path in place of a content address would read with our rights, not with theirs.
        if (uri.scheme != ContentResolver.SCHEME_CONTENT) throw MobileException.Unsupported()
        val name = runtime.newStagedName()
        try {
            val input = context.contentResolver.openInputStream(uri) ?: throw MobileException.PermissionLost()
            input.use { staging.take(name, it) }
        } catch (_: SecurityException) {
            throw MobileException.PermissionLost()
        } catch (_: FileNotFoundException) {
            throw MobileException.PermissionLost()
        } catch (_: IOException) {
            throw MobileException.PermissionLost()
        }
        name
    }

    suspend fun stageBatch(items: List<Uri>): List<String> = withContext(Dispatchers.IO) {
        try {
            staging.batch(items, { runtime.newStagedName() }) { uri ->
                if (uri.scheme != ContentResolver.SCHEME_CONTENT) throw MobileException.Unsupported()
                context.contentResolver.openInputStream(uri) ?: throw MobileException.PermissionLost()
            }
        } catch (error: Exception) {
            throw if (error is MobileException) error else MobileException.PermissionLost()
        }
    }

    suspend fun stage(file: File): String = withContext(Dispatchers.IO) {
        val name = runtime.newStagedName()
        try {
            file.inputStream().use { staging.take(name, it) }
        } catch (_: IOException) {
            throw MobileException.PermissionLost()
        }
        name
    }

    /** Write [file] where the person asked for it. Half a copy is removed again. */
    suspend fun deliver(file: StagedFile, uri: Uri) = withContext(Dispatchers.IO) {
        val resolver = context.contentResolver
        try {
            val output = resolver.openOutputStream(uri, "wt") ?: throw IOException()
            output.use { staging.give(file.id, file.bytes.toLong(), it) }
        } catch (error: Exception) {
            runCatching { DocumentsContract.deleteDocument(resolver, uri) }
            throw if (error is MobileException) error else MobileException.PermissionLost()
        } finally {
            discard(file.id)
        }
    }

    fun discard(name: String) {
        runCatching { runtime.discardStaged(name) }
    }

    /** The name to show on the screen. It is never recorded or sent. */
    suspend fun displayName(uri: Uri): String? = withContext(Dispatchers.IO) {
        runCatching {
            context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
                if (it.moveToFirst()) it.getString(0) else null
            }
        }.getOrNull()
    }

    fun trim(level: Int) {
        if (!starting.isInitialized()) return
        @Suppress("DEPRECATION")
        val critical = level == ComponentCallbacks2.TRIM_MEMORY_RUNNING_CRITICAL ||
            level == ComponentCallbacks2.TRIM_MEMORY_RUNNING_LOW ||
            level >= ComponentCallbacks2.TRIM_MEMORY_MODERATE
        when {
            critical -> runtime.trimMemory(TrimLevel.CRITICAL)
            level >= ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN -> runtime.trimMemory(TrimLevel.BACKGROUND)
        }
    }
}
