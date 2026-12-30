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
import dev.hamzalabs.maktab.core.generated.SyncRecovery
import dev.hamzalabs.maktab.core.generated.syncHttpStatus
import dev.hamzalabs.maktab.core.generated.finishProof
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import dev.hamzalabs.maktab.MaktabApp
import dev.hamzalabs.maktab.core.generated.nativeTokens
import dev.hamzalabs.maktab.core.generated.sessionAccount
import dev.hamzalabs.maktab.core.generated.regionalOrigin
import dev.hamzalabs.maktab.core.generated.resourceProof
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import org.json.JSONObject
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

// HttpURLConnection returns -1 when it cannot parse a status line.
internal fun checkedHttpStatus(status: Int): Int {
    if (status < 0) throw IOException("missing http status")
    return status
}

enum class SignInState { NONE, WORKING, CLOSED, CANCELLED, OFFLINE, DONE }

/**
 * Sign in with the browser of the phone (RFC 8252). The core makes the requests and checks the
 * answers. This class sends them, opens a Custom Tab and lets the Keystore sign the proof.
 */
class SignIn(private val context: Context, private val scope: CoroutineScope) {
    var state by mutableStateOf(SignInState.NONE)
        private set
    private val app get() = context.applicationContext as MaktabApp
    private var home = ""
    private val rotation = Mutex()
    var signedIn by mutableStateOf(false)
        private set
    var documents by mutableStateOf<List<SharedDocument>>(emptyList())
        private set

    init {
        scope.launch {
            signedIn = withContext(Dispatchers.IO) { app.settings.session() != null }
            if (signedIn) reload()
        }
    }

    private var attempt: SignInAttempt? = null
    /** The browser is open and has not come back with an answer. */
    private var away = false

    fun begin(from: Context, region: String, organisation: String) {
        if (signedIn || state == SignInState.WORKING) return
        home = region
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
                    val reply = if (first.nonce != null && first.status != HttpURLConnection.HTTP_OK) {
                        send(request, prove(key, request, first.nonce))
                    } else first
                    val issued = now()
                    val id = sessionAccount(nativeTokens(reply.body, issued).access, home)
                    app.settings.saveSession(home, reply.body, issued)
                    app.core.account(home, id)
                }
                signedIn = true
                end(SignInState.DONE)
                reload()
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

    private fun send(request: SignInRequest, proof: String?, nonceIsAnswer: Boolean = false, access: String? = null, once: String? = null, limit: Int = MAX_ANSWER, get: Boolean = false, sync: Boolean = false): Answer {
        val connection = URL(request.url).openConnection() as HttpURLConnection
        try {
            if (connection.url.protocol != "https") throw MobileException.PermissionLost()
            connection.requestMethod = if (get) "GET" else "POST"
            connection.useCaches = false
            connection.instanceFollowRedirects = false
            connection.connectTimeout = 15_000
            connection.readTimeout = 15_000
            if (!get) {
                connection.doOutput = true
                connection.setRequestProperty("Content-Type", "application/json")
            }
            proof?.let { connection.setRequestProperty("DPoP", it) }
            access?.let { connection.setRequestProperty("Authorization", "DPoP $it") }
            once?.let { connection.setRequestProperty("Idempotency-Key", it) }
            if (!get) connection.outputStream.use { it.write(request.body) }
            val status = checkedHttpStatus(connection.responseCode)
            val nonce = connection.getHeaderField("DPoP-Nonce")
            if (status !in 200..299 && nonceIsAnswer && nonce != null && (!sync || status == 401 || status == 400)) {
                return Answer(status, ByteArray(0), nonce)
            }
            if (sync && status == 409) throw MobileException.Stale()
            if (sync || request.url.endsWith("/auth/native/refresh")) syncHttpStatus(status.toUShort())
            if (status !in 200..299) throw MobileException.Unsupported()
            if (get && !connection.contentType?.substringBefore(';').equals("application/octet-stream", ignoreCase = true)) {
                throw MobileException.PermissionLost()
            }
            if (get && connection.contentLengthLong > limit) throw MobileException.Stale()
            if (connection.contentLengthLong > limit) throw MobileException.BudgetExceeded()
            return Answer(status, connection.inputStream.use { it.readNBytesCompat(limit, get) }, nonce)
        } finally {
            connection.disconnect()
        }
    }

    private fun java.io.InputStream.readNBytesCompat(limit: Int, checkpoint: Boolean): ByteArray {
        val out = java.io.ByteArrayOutputStream()
        val buffer = ByteArray(8 * 1024)
        while (true) {
            val count = read(buffer)
            if (count < 0) return out.toByteArray()
            if (out.size() + count > limit) {
                if (checkpoint) throw MobileException.Stale()
                throw MobileException.BudgetExceeded()
            }
            out.write(buffer, 0, count)
        }
    }

    private fun prove(key: KeyStore.PrivateKeyEntry, request: SignInRequest, nonce: String?, access: String? = null, get: Boolean = false): String {
        val point = (key.certificate.publicKey as ECPublicKey).w
        val public = byteArrayOf(4) + fixed(point.affineX.toByteArray()) + fixed(point.affineY.toByteArray())
        val input = resourceProof(request.url, public, nonce, now(), access, get)
        val signature = Signature.getInstance("SHA256withECDSA").run {
            initSign(key.privateKey as PrivateKey)
            update(input)
            sign()
        }
        return finishProof(input, signature)
    }

    private fun post(path: String, body: ByteArray, access: String?, once: String?, limit: Int): ByteArray {
        val request = SignInRequest(regionalOrigin(app.settings.region) + path, body, true)
        val key = proofKey()
        val first = send(request, prove(key, request, null, access), true, access, once, limit)
        return if (first.status in 200..299) first.body
        else send(request, prove(key, request, first.nonce, access), false, access, once, limit).body
    }

    private suspend fun current(): String = rotation.withLock {
        val settings = app.settings
        val old = settings.session() ?: throw MobileException.KeyLocked()
        if (old.expiresUnix > now() + 30uL) return@withLock old.access
        val body = JSONObject().put("refresh_token", old.refresh).toString().toByteArray()
        val answer = post("/auth/native/refresh", body, null, null, MAX_ANSWER)
        val issued = now()
        val next = nativeTokens(answer, issued)
        if (sessionAccount(next.access, settings.region) != settings.accountId()) throw MobileException.Unsupported()
        settings.saveSession(settings.region, answer, issued)
        next.access
    }

    suspend fun resource(path: String, body: ByteArray = "{}".toByteArray(), once: String? = null, limit: Int = MAX_ANSWER): ByteArray =
        withContext(Dispatchers.IO) { post(path, body, current(), once, limit) }

    fun logout() {
        scope.launch {
            withContext(Dispatchers.IO) {
                runCatching { resource("/auth/native/logout") }
                rotation.withLock {
                    app.settings.forget()
                    app.core.runtime.selectAccount(null)
                }
            }
            documents = emptyList()
            signedIn = false
            end(SignInState.NONE)
        }
    }

    fun reload() {
        scope.launch {
            runCatching {
                val list = JSONObject(resource("/v1/mobile/shared").decodeToString()).getJSONArray("documents")
                List(list.length()) { index ->
                    val row = list.getJSONObject(index)
                    SharedDocument(java.util.UUID.fromString(row.getString("id")).toString(), row.getString("title"),
                        row.getBoolean("owned"), row.optString("envelope_id").takeIf { it.isNotBlank() && it != "null" }?.let { java.util.UUID.fromString(it).toString() })
                }
            }.onSuccess { if (signedIn) documents = it }.onFailure { state = SignInState.OFFLINE }
            runCatching {
                val trust = resource("/v1/sign/trust-list", limit = 2 * 1024 * 1024)
                withContext(Dispatchers.IO) { app.core.runtime.loadTrustList(trust, now()) }
            }
        }
    }

    /** The socket host has already been pinned by syncConnect. Use a fresh proof per page
     * and per nonce challenge, and never accept a location supplied by a room. */
    suspend fun checkpoint(host: String, plan: SyncRecovery): Pair<List<ByteArray>, ByteArray> =
        withContext(Dispatchers.IO) {
            val origin = regionalOrigin(app.settings.region)
            if (origin != "https://$host") throw MobileException.PermissionLost()
            val key = proofKey()
            suspend fun fetch(path: String, body: ByteArray?, limit: Int): ByteArray {
                val access = current()
                if (regionalOrigin(app.settings.region) != origin) throw MobileException.PermissionLost()
                val request = SignInRequest(origin + path, body ?: byteArrayOf(), true)
                fun attempt(nonce: String?) = send(
                    request, prove(key, request, nonce, access, get = body == null),
                    nonceIsAnswer = nonce == null, access = access, limit = limit, get = body == null, sync = true,
                )
                val first = attempt(null)
                return if (first.status == 200) first.body else attempt(first.nonce).body
            }
            val replies = plan.queries.map { fetch(plan.recoveryPath, it, 128 * 1024) }
            replies to fetch(plan.checkpointPath, null, plan.limit.toInt())
        }

    suspend fun socket(id: String): okhttp3.Request = withContext(Dispatchers.IO) {
        val url = regionalOrigin(app.settings.region) + "/v1/mobile/documents/$id/sync"
        val access = current()
        val proof = prove(proofKey(), SignInRequest(url, byteArrayOf(), true), null, access, true)
        okhttp3.Request.Builder().url(url).header("Authorization", "DPoP $access")
            .header("DPoP", proof).header("Sec-WebSocket-Protocol", "maktab.collab.v1").build()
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

class SharedDocument(val id: String, val title: String, val owned: Boolean, val envelope: String?)
