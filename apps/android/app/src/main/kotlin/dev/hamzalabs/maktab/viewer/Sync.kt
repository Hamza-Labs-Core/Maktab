package dev.hamzalabs.maktab.viewer

import dev.hamzalabs.maktab.auth.SignIn
import dev.hamzalabs.maktab.core.generated.MobileSession
import dev.hamzalabs.maktab.core.generated.MobileException
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.isActive
import kotlinx.coroutines.withTimeoutOrNull
import okhttp3.OkHttpClient
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import okio.ByteString.Companion.toByteString

private val sockets = OkHttpClient.Builder().followRedirects(false).followSslRedirects(false).build()

/** A WELCOME can precede the very same stale checkpoint on every connection.
 * Healthy frames reset the delay. A new cursor or successful installation clears stalls. */
internal class SyncBackoff {
    var pause = 1000L
        private set
    private var cursor: Pair<UInt, ULong>? = null
    private var stalls = 0
    var installed = false
        private set

    fun healthy() { pause = 1000L }
    fun retry() { pause = minOf(30000L, pause * 2) }

    fun recovery(epoch: UInt, revision: ULong) {
        val next = epoch to revision
        if (next != cursor) {
            cursor = next
            installed = false
            stalls = 0
            healthy()
        }
    }

    fun completed() {
        installed = true
        stalls = 0
        healthy()
    }

    fun stalled(): Boolean {
        stalls += 1
        pause = maxOf(pause, 1000L shl (stalls - 1))
        return stalls >= 5
    }
}

/** A single consumer orders frames and timer ticks. Closed sessions retain their outbox. */
internal suspend fun syncDocument(account: SignIn, id: String, session: MobileSession) {
    fun now() = System.currentTimeMillis().toULong()
    val backoff = SyncBackoff()
    while (currentCoroutineContext().isActive) {
        val queue = Channel<ByteArray>(8)
        var socket: WebSocket? = null
        try {
            val request = account.socket(id)
            val hello = session.syncConnect(request.url.host, now())
            val channel = sockets.newWebSocket(request, object : WebSocketListener() {
                override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
                    if (bytes.size > 8 * 1024 * 1024 || queue.trySend(bytes.toByteArray()).isFailure) {
                        queue.close()
                        webSocket.cancel()
                    }
                }
                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                    val code = response?.code
                    val denied = code != null && code in 300..499 && code !in listOf(408, 409, 425, 429)
                    queue.close(if (denied) MobileException.PermissionLost() else null)
                }
                override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                    queue.close(if (code in listOf(1008, 4401, 4403)) MobileException.PermissionLost() else null)
                }
            })
            socket = channel
            if (!channel.send(hello.toByteString())) throw java.io.IOException()
            while (currentCoroutineContext().isActive) {
                val received = withTimeoutOrNull(500) { queue.receiveCatching() }
                received?.exceptionOrNull()?.let { throw it }
                if (received?.isClosed == true) break
                val frame = received?.getOrNull()
                val step = if (frame == null) session.syncTick(now()) else session.syncReceive(frame, now())
                val recovery = step.recovery
                if (recovery != null) {
                    if (channel.close(1000, null)) socket = null else channel.cancel()
                    backoff.recovery(recovery.epoch, recovery.revision)
                    if (backoff.installed) throw MobileException.Stale()
                    val (replies, bytes) = account.checkpoint(request.url.host, recovery)
                    currentCoroutineContext().ensureActive()
                    session.syncApplyCheckpoint(request.url.host, recovery.ticket, replies, bytes, now())
                    backoff.completed()
                    break
                }
                if (step.send.any { !channel.send(it.toByteString()) }) break
                if (step.close && !step.retry) return
                if (step.close || step.retry) break
                if (frame != null) backoff.healthy()
            }
        } catch (cancelled: kotlinx.coroutines.CancellationException) {
            throw cancelled
        } catch (_: MobileException.Stale) {
            if (backoff.stalled()) return
        } catch (_: MobileException.PermissionLost) {
            return
        } catch (_: MobileException.BudgetExceeded) {
            return
        } catch (_: MobileException.KeyLocked) {
            return
        } catch (_: MobileException.Unsupported) {
            return
        } catch (_: Exception) {
            // Offline. Session diagnostics and pending changes stay in the core.
        } finally {
            socket?.cancel()
            queue.cancel()
            runCatching { session.syncDisconnect() }
        }
        delay(backoff.pause)
        backoff.retry()
    }
}
