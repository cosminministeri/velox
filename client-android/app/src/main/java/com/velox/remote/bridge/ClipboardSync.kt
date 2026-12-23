package com.velox.remote.bridge

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.Handler
import android.os.Looper
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.CancellationException

/**
 * Bidirectional Android [ClipboardManager] bridge with anti-loop protection.
 *
 * Ensures remote clipboard writes never echo back to the sender and safely marshals all
 * [ClipboardManager] interactions onto the main Looper.
 */
class ClipboardSync(
    context: Context,
    private val onLocalClipboardChanged: (String) -> Unit,
) {
    private val appContext: Context = context.applicationContext ?: context
    private val mainHandler = Handler(Looper.getMainLooper())
    private val clipboardManager: ClipboardManager? =
        appContext.getSystemService(ClipboardManager::class.java)

    private val running = AtomicBoolean(false)
    private val pendingRemoteSeq = AtomicLong(0L)
    private val stateLock = Any()

    @Volatile
    private var latestPendingRemoteText: String? = null
    private var lastRemoteHash: Int = 0
    private var lastRemoteText: String? = null
    private var lastLocalSentText: String? = null

    private val listener = ClipboardManager.OnPrimaryClipChangedListener {
        if (!running.get()) return@OnPrimaryClipChangedListener
        handlePrimaryClipChanged()
    }

    /**
     * Begins listening to local Android clipboard updates.
     */
    fun start() {
        if (!running.compareAndSet(false, true)) return
        runOnMain {
            if (!running.get()) return@runOnMain
            try {
                clipboardManager?.addPrimaryClipChangedListener(listener)
            } catch (_: SecurityException) {
                // Restricted clipboard access on locked/managed profiles.
            } catch (_: IllegalStateException) {
                // Service unavailable.
            }
        }
    }

    /**
     * Applies clipboard text received from the remote peer while suppressing echo-back.
     */
    fun applyRemoteClipboard(text: String) {
        if (!running.get()) return
        if (text.length > MAX_CLIPBOARD_CHARS) return

        val seq = synchronized(stateLock) {
            if (lastRemoteText == text &&
                lastRemoteHash == text.hashCode() &&
                latestPendingRemoteText == null
            ) {
                // Already synced with this remote payload; avoid redundant writes.
                return
            }
            if (latestPendingRemoteText == text) {
                return
            }
            latestPendingRemoteText = text
            pendingRemoteSeq.incrementAndGet()
        }

        runOnMain {
            if (!running.get() || seq != pendingRemoteSeq.get()) return@runOnMain

            val prevRemoteText: String?
            val prevRemoteHash: Int
            val prevLocalSentText: String?
            synchronized(stateLock) {
                if (!running.get() || seq != pendingRemoteSeq.get()) return@runOnMain
                if (lastRemoteText == text && lastRemoteHash == text.hashCode()) {
                    latestPendingRemoteText = null
                    return@runOnMain
                }
                prevRemoteText = lastRemoteText
                prevRemoteHash = lastRemoteHash
                prevLocalSentText = lastLocalSentText
                lastRemoteText = text
                lastRemoteHash = text.hashCode()
                lastLocalSentText = text
                latestPendingRemoteText = null
            }

            val written = try {
                val manager = clipboardManager
                if (manager != null) {
                    manager.setPrimaryClip(ClipData.newPlainText(CLIP_LABEL, text))
                    true
                } else {
                    false
                }
            } catch (_: SecurityException) {
                // Clipboard write restricted while app is backgrounded.
                false
            } catch (_: IllegalStateException) {
                // Clipboard service temporarily unavailable.
                false
            }

            if (!written) {
                synchronized(stateLock) {
                    if (seq == pendingRemoteSeq.get() && lastRemoteText == text) {
                        lastRemoteText = prevRemoteText
                        lastRemoteHash = prevRemoteHash
                        lastLocalSentText = prevLocalSentText
                    }
                }
            }
        }
    }

    /**
     * Stops listening and unregisters [ClipboardManager.OnPrimaryClipChangedListener].
     */
    fun stop() {
        if (!running.compareAndSet(true, false)) return
        pendingRemoteSeq.incrementAndGet()
        synchronized(stateLock) {
            latestPendingRemoteText = null
            lastRemoteText = null
            lastRemoteHash = 0
            lastLocalSentText = null
        }
        runOnMain {
            try {
                clipboardManager?.removePrimaryClipChangedListener(listener)
            } catch (_: IllegalStateException) {
                // Already detached.
            }
        }
    }

    private fun handlePrimaryClipChanged() {
        val clip = try {
            clipboardManager?.primaryClip
        } catch (_: SecurityException) {
            return
        } catch (_: IllegalStateException) {
            return
        } ?: return

        if (clip.itemCount <= 0) return
        val item = clip.getItemAt(0) ?: return
        val directText = item.text?.toString()
        val rawText = when {
            !directText.isNullOrEmpty() -> directText
            item.uri != null -> return
            else -> try {
                item.coerceToText(appContext)?.toString()
            } catch (_: RuntimeException) {
                null
            }
        } ?: return

        if (rawText.isEmpty() || rawText.length > MAX_CLIPBOARD_CHARS) return

        val shouldEmit = synchronized(stateLock) {
            val hash = rawText.hashCode()
            if (lastRemoteText != null && lastRemoteHash == hash && lastRemoteText == rawText) {
                // Anti-loop guard: ignore the change event caused by applyRemoteClipboard().
                false
            } else if (lastLocalSentText == rawText) {
                false
            } else {
                lastRemoteText = null
                lastRemoteHash = 0
                lastLocalSentText = rawText
                true
            }
        }

        if (shouldEmit) {
            try {
                onLocalClipboardChanged(rawText)
            } catch (e: CancellationException) {
                throw e
            } catch (_: IllegalStateException) {
                // Session closed while dispatching clipboard update.
            }
        }
    }

    private fun runOnMain(block: () -> Unit) {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            block()
        } else {
            mainHandler.post(block)
        }
    }

    private companion object {
        private const val CLIP_LABEL = "Velox Clipboard"
        private const val MAX_CLIPBOARD_CHARS = 262_144
    }
}
