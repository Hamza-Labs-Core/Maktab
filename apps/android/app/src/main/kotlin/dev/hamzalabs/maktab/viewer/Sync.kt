package dev.hamzalabs.maktab.viewer

import dev.hamzalabs.maktab.auth.SignIn
import dev.hamzalabs.maktab.core.generated.MobileSession
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.withTimeoutOrNull
import okhttp3.OkHttpClient
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import okio.ByteString.Companion.toByteString

private val sockets = OkHttpClient.Builder().followRedirects(false).followSslRedirects(false).build()

/** A single consumer orders frames and timer ticks. Closed sessions retain their outbox. */
internal suspend fun syncDocument(account: SignIn, id: String, session: MobileSession) {
    fun now() = System.currentTimeMillis().toULong()
    var pause = 1000L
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
                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) { queue.close() }
                override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { queue.close() }
            })
            socket = channel
            if (!channel.send(hello.toByteString())) return
            while (currentCoroutineContext().isActive) {
                val received = withTimeoutOrNull(500) { queue.receiveCatching() }
                if (received?.isClosed == true) break
                val frame = received?.getOrNull()
                val step = if (frame == null) session.syncTick(now()) else session.syncReceive(frame, now())
                if (frame != null) pause = 1000L
                if (step.send.any { !channel.send(it.toByteString()) }) break
                if (step.needsSnapshot || (step.close && !step.retry)) return
                if (step.close || step.retry) break
            }
        } catch (cancelled: kotlinx.coroutines.CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            // Offline. Session diagnostics and pending changes stay in the core.
        } finally {
            socket?.cancel()
            queue.cancel()
            runCatching { session.syncDisconnect() }
        }
        delay(pause)
        pause = minOf(30000L, pause * 2)
    }
}
