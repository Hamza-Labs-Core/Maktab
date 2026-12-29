package dev.hamzalabs.maktab

import dev.hamzalabs.maktab.core.Staging
import dev.hamzalabs.maktab.core.generated.MobileException
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.io.InputStream

class StagingTest {
    @get:Rule
    val folder = TemporaryFolder()
    private lateinit var staging: Staging

    @Test
    fun batchDeduplicatesAndRollsBackOnAggregateOverflow() {
        val ids = listOf("first","second","first")
        assertThrows(MobileException.BudgetExceeded::class.java) {
            staging.batch(ids, { it }, 5) { ByteArray(3).inputStream() }
        }
        assertEquals(emptyList<String>(), files())
        assertEquals(listOf("first","second"), staging.batch(ids, { it }, 6) { ByteArray(3).inputStream() })
        assertThrows(MobileException.BudgetExceeded::class.java) {
            staging.batch((0..Staging.MAX_ITEMS).toList(), { it.toString() }) { byteArrayOf(1).inputStream() }
        }
    }

    @Test
    fun sharedTextUsesUtf8ByteLimitsAndPreservesWhitespace() {
        val text = "  مرحبا\n"
        val bytes = text.toByteArray(Charsets.UTF_8)
        assertThrows(MobileException.BudgetExceeded::class.java) {
            staging.takeText("over", text, bytes.size.toLong() - 1)
        }
        assertThrows(MobileException.Unsupported::class.java) {
            staging.takeText("blank", " \t\n")
        }
        staging.takeText("note", text, bytes.size.toLong())
        assertEquals(listOf("note"), files())
        assertArrayEquals(bytes, staging.folder.resolve("note").readBytes())
    }

    @Test
    fun coldStartSweepsAbandonedInboxCopiesAndKeepsTheRestoredDocument() {
        val active = "A".repeat(32)
        val queued = "_b-1".repeat(8)
        for (name in listOf(active, queued, "unrelated")) {
            staging.take(name, byteArrayOf(1).inputStream())
        }
        staging.sweepOrphans(active)
        assertEquals(setOf(active, "unrelated"), files().toSet())
        staging.sweepOrphans(null)
        assertEquals(listOf("unrelated"), files())
    }

    @Before
    fun open() {
        staging = Staging(folder.newFolder("staging"))
    }

    private fun files() = staging.folder.list()!!.toList()

    @Test
    fun aCopyAppearsWhole() {
        val bytes = ByteArray(200_000) { it.toByte() }
        staging.take("name", bytes.inputStream())
        assertEquals(listOf("name"), files())
        val out = ByteArrayOutputStream()
        staging.give("name", bytes.size.toLong(), out)
        assertArrayEquals(bytes, out.toByteArray())
        assertThrows(IOException::class.java) { staging.give("name", 5, ByteArrayOutputStream()) }
    }

    @Test
    fun halfACopyIsNoCopy() {
        val breaks = object : InputStream() {
            private var left = 100_000
            override fun read(): Int = if (left-- > 0) 1 else throw IOException()
        }
        assertThrows(IOException::class.java) { staging.take("name", breaks) }
        assertThrows(MobileException.BudgetExceeded::class.java) {
            staging.take("name", ByteArray(1_001).inputStream(), limit = 1_000)
        }
        assertThrows(MobileException.Unsupported::class.java) { staging.take("name", ByteArray(0).inputStream()) }
        assertEquals(emptyList<String>(), files())
    }
}
