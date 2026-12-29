package dev.hamzalabs.maktab.core

import dev.hamzalabs.maktab.core.generated.MobileException
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream

/** Private copies of opened and exported files. Their names say nothing about them. */
class Staging(val folder: File) {
    init {
        folder.mkdirs()
    }

    /** Only opaque names issued by newStagedName belong to the previous process. */
    fun sweepOrphans(restored: String?) {
        val issued = Regex("[A-Za-z0-9_-]{32}")
        folder.listFiles()?.forEach { file ->
            if (file.name != restored && issued.matches(file.name) && file.isFile) file.delete()
        }
    }

    fun takeText(name: String, text: CharSequence, limit: Long = MAX_TEXT_BYTES) {
        if (text.length.toLong() > limit) throw MobileException.BudgetExceeded()
        if (text.isBlank()) throw MobileException.Unsupported()
        val bytes = text.toString().toByteArray(Charsets.UTF_8)
        if (bytes.size.toLong() > limit) throw MobileException.BudgetExceeded()
        bytes.inputStream().use { take(name, it, limit) }
    }

    /** Copy [input] under [name]. The name appears only when every byte is written. */
    fun take(name: String, input: InputStream, limit: Long = MAX_BYTES) {
        val part = File(folder, "$name.part")
        try {
            FileOutputStream(part).use { out ->
                val buffer = ByteArray(CHUNK)
                var total = 0L
                while (true) {
                    val count = input.read(buffer)
                    if (count < 0) break
                    total += count
                    if (total > limit) throw MobileException.BudgetExceeded()
                    out.write(buffer, 0, count)
                }
                if (total == 0L) throw MobileException.Unsupported()
                out.fd.sync()
            }
            if (!part.renameTo(File(folder, name))) throw IOException()
        } finally {
            part.delete()
        }
    }

    /** Write the staged file [name] to [output], which fails unless all of it arrives. */
    fun give(name: String, bytes: Long, output: OutputStream) {
        val copied = File(folder, name).inputStream().use { it.copyTo(output, CHUNK) }
        output.flush()
        if (copied != bytes) throw IOException()
    }

    /** Publish the batch only if every unique stream fits the remaining allowance. */
    fun <T> batch(items: List<T>, name: (T) -> String, limit: Long = MAX_BYTES, input: (T) -> InputStream): List<String> {
        val unique = linkedSetOf<T>()
        for (item in items) {
            unique.add(item)
            if (unique.size > MAX_ITEMS) throw MobileException.BudgetExceeded()
        }
        if (unique.isEmpty()) throw MobileException.Unsupported()
        val made = mutableListOf<String>()
        var remaining = limit
        try {
            for (item in unique) {
                val id = name(item)
                made.add(id)
                input(item).use { take(id, it, minOf(remaining, 64L * 1024 * 1024)) }
                remaining -= File(folder, id).length()
            }
            return made
        } catch (error: Exception) {
            made.forEach { File(folder, it).delete() }
            throw error
        }
    }

    companion object {
        private const val MAX_TEXT_BYTES = 1024L * 1024
        const val MAX_ITEMS = 10
        const val CHUNK = 64 * 1024
        /** The core refuses what does not fit the memory. This only protects the storage. */
        const val MAX_BYTES = 256L * 1024 * 1024
    }
}
