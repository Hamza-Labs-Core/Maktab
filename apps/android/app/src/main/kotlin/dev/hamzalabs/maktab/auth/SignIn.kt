package dev.hamzalabs.maktab.auth

import android.content.ActivityNotFoundException
import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import androidx.browser.customtabs.CustomTabsIntent
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.net.toUri
import dev.hamzalabs.maktab.core.generated.MobileException
import dev.hamzalabs.maktab.core.generated.SignInAttempt
import dev.hamzalabs.maktab.core.generated.SignInRequest
import dev.hamzalabs.maktab.core.generated.finishProof
import dev.hamzalabs.maktab.core.generated.proofInput
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL
import java.security.GeneralSecurityException
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.PrivateKey
import java.security.Signature
import java.security.interfaces.ECPublicKey
import java.security.spec.ECGenParameterSpec

enum class SignInState { NONE, WORKING, CLOSED, CANCELLED, OFFLINE, DONE }

/**
 * Sign in with the browser of the phone (RFC 8252). The core makes the requests and checks the
 * answers. This class sends them, opens a Custom Tab and lets the Keystore sign the proof.
 */
class SignIn(private val context: Context, private val scope: CoroutineScope) {
    var state by mutableStateOf(SignInState.NONE)
        private set
    private var attempt: SignInAttempt? = null
    /** The browser is open and has not come back with an answer. */
    private var away = false

    fun begin(from: Context, region: String, organisation: String) {
        end(SignInState.WORKING)
        scope.launch {
            try {
                val next = SignInAttempt(region, organisation)
                attempt = next
                val answer = withContext(Dispatchers.IO) { send(next.startRequest(), null) }
                val address = next.acceptStart(answer.body, now())
                CustomTabsIntent.Builder().setShareState(CustomTabsIntent.SHARE_STATE_OFF).build().launchUrl(from, address.toUri())
                away = true
            } catch (error: Exception) {
                end(outcome(error))
            }
        }
    }

    /** The verified link that the browser opened. Any other link does not get here. */
    fun callback(address: String) {
        val now = attempt ?: return
        away = false
        scope.launch {
            try {
                val request = now.acceptCallback(address, now())
                withContext(Dispatchers.IO) {
                    val key = proofKey()
                    val first = send(request, prove(key, request, null), nonceIsAnswer = true)
                    // The server names a nonce once, and wants it in the proof.
                    if (first.nonce != null && first.status != HttpURLConnection.HTTP_OK) {
                        send(request, prove(key, request, first.nonce))
                    }
                }
                end(SignInState.DONE)
            } catch (error: Exception) {
                end(outcome(error))
            }
        }
    }

    /** The app is in front again. Without an answer the person closed the browser. */
    fun returned() {
        if (away) end(SignInState.CANCELLED)
    }

    private fun end(next: SignInState) {
        attempt?.destroy()
        attempt = null
        away = false
        state = next
    }

    private fun outcome(error: Exception): SignInState = when (error) {
        is MobileException.Cancelled, is MobileException.Stale -> SignInState.CANCELLED
        is IOException -> SignInState.OFFLINE
        is MobileException, is GeneralSecurityException, is ActivityNotFoundException -> SignInState.CLOSED
        else -> throw error
    }

    private class Answer(val status: Int, val body: ByteArray, val nonce: String?)

    private fun send(request: SignInRequest, proof: String?, nonceIsAnswer: Boolean = false): Answer {
        val connection = URL(request.url).openConnection() as HttpURLConnection
        try {
            connection.requestMethod = "POST"
            connection.instanceFollowRedirects = false
            connection.connectTimeout = 15_000
            connection.readTimeout = 15_000
            connection.doOutput = true
            connection.setRequestProperty("Content-Type", "application/json")
            proof?.let { connection.setRequestProperty("DPoP", it) }
            connection.outputStream.use { it.write(request.body) }
            val status = connection.responseCode
            val nonce = connection.getHeaderField("DPoP-Nonce")
            if (status != HttpURLConnection.HTTP_OK) {
                if (nonceIsAnswer && nonce != null) return Answer(status, ByteArray(0), nonce)
                throw MobileException.Unsupported()
            }
            return Answer(status, connection.inputStream.use { it.readNBytesCompat(MAX_ANSWER) }, nonce)
        } finally {
            connection.disconnect()
        }
    }

    private fun java.io.InputStream.readNBytesCompat(limit: Int): ByteArray {
        val out = java.io.ByteArrayOutputStream()
        val buffer = ByteArray(8 * 1024)
        while (true) {
            val count = read(buffer)
            if (count < 0) return out.toByteArray()
            if (out.size() + count > limit) throw MobileException.BudgetExceeded()
            out.write(buffer, 0, count)
        }
    }

    private fun prove(key: KeyStore.PrivateKeyEntry, request: SignInRequest, nonce: String?): String {
        val point = (key.certificate.publicKey as ECPublicKey).w
        val public = byteArrayOf(4) + fixed(point.affineX.toByteArray()) + fixed(point.affineY.toByteArray())
        val input = proofInput(request.url, public, nonce, now())
        val signature = Signature.getInstance("SHA256withECDSA").run {
            initSign(key.privateKey as PrivateKey)
            update(input)
            sign()
        }
        return finishProof(input, signature)
    }

    /** The key that every request of this installation is proved with. It cannot be copied. */
    private fun proofKey(): KeyStore.PrivateKeyEntry {
        val store = KeyStore.getInstance(STORE).apply { load(null) }
        if (!store.containsAlias(ALIAS)) {
            KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_EC, STORE).run {
                initialize(
                    KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_SIGN)
                        .setAlgorithmParameterSpec(ECGenParameterSpec("secp256r1"))
                        .setDigests(KeyProperties.DIGEST_SHA256)
                        .build(),
                )
                generateKeyPair()
            }
        }
        return store.getEntry(ALIAS, null) as? KeyStore.PrivateKeyEntry ?: throw MobileException.KeyLocked()
    }

    companion object {
        private const val STORE = "AndroidKeyStore"
        private const val ALIAS = "maktab.proof"
        private const val MAX_ANSWER = 64 * 1024

        private fun now(): ULong = (System.currentTimeMillis() / 1000).toULong()

        /** A coordinate in exactly 32 bytes, without the sign byte and with its leading zeros. */
        fun fixed(number: ByteArray): ByteArray {
            val digits = number.dropWhile { it == 0.toByte() }.toByteArray()
            require(digits.size <= 32)
            return ByteArray(32 - digits.size) + digits
        }
    }
}
