package com.velox.remote.bridge

import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import androidx.core.content.FileProvider
import androidx.core.graphics.scale
import com.velox.remote.i18n.tr
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.security.MessageDigest
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancelChildren
import kotlinx.coroutines.launch

/**
 * Bidirectional Android [ClipboardManager] bridge supporting UTF-8 text (up to 2 MiB) and
 * PNG images (up to 8 MiB) with anti-loop protection and Android 10–15 window-focus sync.
 *
 * Ensures remote clipboard writes never echo back to the sender and safely marshals all
 * [ClipboardManager] interactions onto the main Looper while keeping image decoding/encoding
 * strictly off the main thread.
 */
class ClipboardSync(
    context: Context,
    private val onLocalClipboardChanged: (String) -> Unit,
    private val onLocalClipboardImageChanged: (width: Int, height: Int, pngBytes: ByteArray) -> Unit =
        { _, _, _ -> },
    private val localDeviceName: String? = null,
) {
    private val appContext: Context = context.applicationContext ?: context
    private val mainHandler = Handler(Looper.getMainLooper())
    private val clipboardManager: ClipboardManager? =
        appContext.getSystemService(ClipboardManager::class.java)
    private val ioScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    private val running = AtomicBoolean(false)
    private val pendingRemoteSeq = AtomicLong(0L)
    private val pendingRemoteImageSeq = AtomicLong(0L)
    private val stateLock = Any()

    @Volatile
    private var latestPendingRemoteText: String? = null
    private var lastRemoteHash: Int = 0
    private var lastRemoteText: String? = null
    private var lastRemoteTextSha256: String? = null
    private var lastLocalSentText: String? = null

    private var lastRemoteImageSha256: String? = null
    private var lastRemoteImageUri: String? = null
    private var lastLocalSentImageSha256: String? = null

    private val listener = ClipboardManager.OnPrimaryClipChangedListener {
        if (!running.get()) return@OnPrimaryClipChangedListener
        inspectAndEmitPrimaryClip(forceEmit = false)
    }

    private val focusSyncRunnable = Runnable {
        if (!running.get()) return@Runnable
        inspectAndEmitPrimaryClip(forceEmit = false)
    }

    /**
     * Begins listening to local Android clipboard updates and schedules an initial focus sync.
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
            scheduleFocusSync()
        }
    }

    /**
     * Triggers a delayed clipboard inspection when the Activity regains window focus.
     *
     * Required on Android 10–15 (API 29+) because the OS restricts clipboard reads while the
     * app is backgrounded and grants read permission shortly after `onWindowFocusChanged(true)`.
     */
    fun syncOnWindowFocus() {
        if (!running.get()) return
        runOnMain {
            if (!running.get()) return@runOnMain
            scheduleFocusSync()
        }
    }

    /**
     * Immediately reads the current Android primary clip (text or image) and pushes it to the
     * remote peer, bypassing deduplication so the user can always force-sync with 1 tap.
     *
     * Returns `true` if clipboard text was dispatched or a clipboard image was queued for upload.
     */
    fun forceSendLocalClipboard(): Boolean {
        if (!running.get()) return false
        if (Looper.myLooper() == Looper.getMainLooper()) {
            return inspectAndEmitPrimaryClip(forceEmit = true)
        }
        val dispatched = AtomicBoolean(false)
        val latch = CountDownLatch(1)
        mainHandler.post {
            try {
                if (running.get()) {
                    dispatched.set(inspectAndEmitPrimaryClip(forceEmit = true))
                }
            } finally {
                latch.countDown()
            }
        }
        try {
            latch.await(FORCE_SYNC_TIMEOUT_MS, TimeUnit.MILLISECONDS)
        } catch (_: InterruptedException) {
            Thread.currentThread().interrupt()
        }
        return dispatched.get()
    }

    /**
     * Applies clipboard text received from the remote peer while suppressing echo-back and
     * deduplicating legacy + `ClipboardV2` deliveries by SHA-256.
     */
    fun applyRemoteClipboard(text: String, sourceDevice: String? = null) {
        if (!running.get()) return
        if (text.length > MAX_CLIPBOARD_CHARS || text.indexOf('\u0000') >= 0) return
        val utf8Bytes = text.toByteArray(Charsets.UTF_8)
        if (utf8Bytes.size > MAX_CLIPBOARD_UTF8_BYTES) return
        val sha256 = sha256Hex(utf8Bytes)

        var alreadyApplied = false
        val seq = synchronized(stateLock) {
            if ((lastRemoteTextSha256 == sha256 &&
                    lastRemoteText == text &&
                    latestPendingRemoteText == null) ||
                latestPendingRemoteText == text
            ) {
                alreadyApplied = true
                0L
            } else {
                latestPendingRemoteText = text
                pendingRemoteSeq.incrementAndGet()
            }
        }
        if (alreadyApplied) {
            if (!sourceDevice.isNullOrBlank()) {
                ClipboardHistoryStore.record(
                    text = text,
                    fromRemote = true,
                    sourceDevice = sourceDevice,
                )
            }
            return
        }

        ClipboardHistoryStore.record(
            text = text,
            fromRemote = true,
            sourceDevice = sourceDevice,
        )

        runOnMain {
            if (!running.get() || seq != pendingRemoteSeq.get()) return@runOnMain

            val prevRemoteText: String?
            val prevRemoteHash: Int
            val prevRemoteSha: String?
            val prevLocalSentText: String?
            synchronized(stateLock) {
                if (!running.get() || seq != pendingRemoteSeq.get()) return@runOnMain
                if (lastRemoteTextSha256 == sha256 &&
                    lastRemoteText == text &&
                    lastRemoteHash == text.hashCode()
                ) {
                    latestPendingRemoteText = null
                    return@runOnMain
                }
                prevRemoteText = lastRemoteText
                prevRemoteHash = lastRemoteHash
                prevRemoteSha = lastRemoteTextSha256
                prevLocalSentText = lastLocalSentText
                lastRemoteText = text
                lastRemoteHash = text.hashCode()
                lastRemoteTextSha256 = sha256
                lastLocalSentText = text
                lastRemoteImageUri = null
                lastRemoteImageSha256 = null
                latestPendingRemoteText = null
            }

            val written = try {
                val manager = clipboardManager
                if (manager != null) {
                    manager.setPrimaryClip(ClipData.newPlainText(tr(CLIP_LABEL), text))
                    true
                } else {
                    false
                }
            } catch (_: SecurityException) {
                false
            } catch (_: IllegalStateException) {
                false
            }

            if (!written) {
                synchronized(stateLock) {
                    if (seq == pendingRemoteSeq.get() && lastRemoteTextSha256 == sha256) {
                        lastRemoteText = prevRemoteText
                        lastRemoteHash = prevRemoteHash
                        lastRemoteTextSha256 = prevRemoteSha
                        lastLocalSentText = prevLocalSentText
                    }
                }
            }
        }
    }

    /**
     * Persists a remote PNG image into `cacheDir/clipboard/`, wraps it in a `FileProvider`
     * `content://` URI, and sets Android's primary clip with anti-loop protection.
     */
    fun applyRemoteClipboardImage(width: Int, height: Int, pngBytes: ByteArray) {
        if (!running.get()) return
        if (width <= 0 || height <= 0) return
        if (pngBytes.size < PNG_MAGIC.size || pngBytes.size > MAX_CLIPBOARD_IMAGE_BYTES) return
        if (!hasPngMagic(pngBytes)) return

        val seq = pendingRemoteImageSeq.incrementAndGet()
        ioScope.launch {
            if (!running.get() || seq != pendingRemoteImageSeq.get()) return@launch
            val sha = sha256Hex(pngBytes)
            val alreadySynced = synchronized(stateLock) {
                lastRemoteImageSha256 == sha
            }
            if (alreadySynced) return@launch

            val contentUri = try {
                val clipDir = File(appContext.cacheDir, CLIPBOARD_CACHE_SUBDIR)
                if (!clipDir.exists() && !clipDir.mkdirs()) return@launch
                val outFile = File(clipDir, "velox_clip_${System.currentTimeMillis()}_$seq.png")
                outFile.writeBytes(pngBytes)
                pruneOldClipboardImages(clipDir, keepFile = outFile)
                FileProvider.getUriForFile(
                    appContext,
                    "${appContext.packageName}.fileprovider",
                    outFile,
                )
            } catch (_: IOException) {
                return@launch
            } catch (_: IllegalArgumentException) {
                return@launch
            } catch (_: SecurityException) {
                return@launch
            }

            runOnMain {
                if (!running.get() || seq != pendingRemoteImageSeq.get()) return@runOnMain

                val uriString = contentUri.toString()
                val prevSha: String?
                val prevUri: String?
                val prevLocalSha: String?
                synchronized(stateLock) {
                    if (!running.get() || seq != pendingRemoteImageSeq.get()) return@runOnMain
                    prevSha = lastRemoteImageSha256
                    prevUri = lastRemoteImageUri
                    prevLocalSha = lastLocalSentImageSha256
                    lastRemoteImageSha256 = sha
                    lastRemoteImageUri = uriString
                    lastLocalSentImageSha256 = sha
                    lastRemoteText = null
                    lastRemoteHash = 0
                    lastRemoteTextSha256 = null
                }

                val written = try {
                    val manager = clipboardManager
                    if (manager != null) {
                        val clip = ClipData.newUri(
                            appContext.contentResolver,
                            tr(CLIP_IMAGE_LABEL),
                            contentUri,
                        )
                        manager.setPrimaryClip(clip)
                        true
                    } else {
                        false
                    }
                } catch (_: SecurityException) {
                    false
                } catch (_: IllegalStateException) {
                    false
                }

                if (!written) {
                    synchronized(stateLock) {
                        if (seq == pendingRemoteImageSeq.get() && lastRemoteImageSha256 == sha) {
                            lastRemoteImageSha256 = prevSha
                            lastRemoteImageUri = prevUri
                            lastLocalSentImageSha256 = prevLocalSha
                        }
                    }
                }
            }
        }
    }

    /**
     * Stops listening, cancels pending IO image work, and unregisters the clipboard listener.
     */
    fun stop() {
        if (!running.compareAndSet(true, false)) return
        pendingRemoteSeq.incrementAndGet()
        pendingRemoteImageSeq.incrementAndGet()
        ioScope.coroutineContext.cancelChildren()
        synchronized(stateLock) {
            latestPendingRemoteText = null
            lastRemoteText = null
            lastRemoteHash = 0
            lastRemoteTextSha256 = null
            lastLocalSentText = null
            lastRemoteImageSha256 = null
            lastRemoteImageUri = null
            lastLocalSentImageSha256 = null
        }
        runOnMain {
            mainHandler.removeCallbacks(focusSyncRunnable)
            try {
                clipboardManager?.removePrimaryClipChangedListener(listener)
            } catch (_: IllegalStateException) {
                // Already detached.
            }
        }
    }

    private fun scheduleFocusSync() {
        mainHandler.removeCallbacks(focusSyncRunnable)
        mainHandler.postDelayed(focusSyncRunnable, FOCUS_SYNC_DELAY_MS)
    }

    private fun inspectAndEmitPrimaryClip(forceEmit: Boolean): Boolean {
        val clip = try {
            clipboardManager?.primaryClip
        } catch (_: SecurityException) {
            return false
        } catch (_: IllegalStateException) {
            return false
        } ?: return false

        if (clip.itemCount <= 0) return false
        if (isSensitiveClip(clip)) return false
        val item = clip.getItemAt(0) ?: return false

        val uri = item.uri
        if (uri != null && isImageClip(clip, uri)) {
            val uriStr = uri.toString()
            val skipRemoteEcho = synchronized(stateLock) {
                !forceEmit && lastRemoteImageUri != null && lastRemoteImageUri == uriStr
            }
            if (skipRemoteEcho) return false
            dispatchLocalImageUri(uri, forceEmit)
            return true
        }

        val directText = item.text?.toString()
        val rawText = when {
            !directText.isNullOrEmpty() -> directText
            uri != null -> return false
            else -> try {
                item.coerceToText(appContext)?.toString()
            } catch (_: RuntimeException) {
                null
            }
        } ?: return false

        if (rawText.isEmpty() ||
            rawText.length > MAX_CLIPBOARD_CHARS ||
            rawText.indexOf('\u0000') >= 0
        ) {
            return false
        }
        val utf8Bytes = rawText.toByteArray(Charsets.UTF_8)
        if (utf8Bytes.size > MAX_CLIPBOARD_UTF8_BYTES) {
            return false
        }
        val sha256 = sha256Hex(utf8Bytes)

        val shouldEmit = synchronized(stateLock) {
            val hash = rawText.hashCode()
            if (!forceEmit &&
                lastRemoteText != null &&
                ((lastRemoteTextSha256 != null && lastRemoteTextSha256 == sha256) ||
                    lastRemoteHash == hash) &&
                lastRemoteText == rawText
            ) {
                false
            } else if (!forceEmit && lastLocalSentText == rawText) {
                false
            } else {
                lastRemoteText = null
                lastRemoteHash = 0
                lastRemoteTextSha256 = null
                lastLocalSentText = rawText
                true
            }
        }

        if (shouldEmit) {
            try {
                onLocalClipboardChanged(rawText)
                // Reached only after isSensitiveClip(clip) returned false and dispatch succeeded.
                ClipboardHistoryStore.record(
                    text = rawText,
                    fromRemote = false,
                    sourceDevice = localDeviceName,
                )
                return true
            } catch (e: CancellationException) {
                throw e
            } catch (_: IllegalStateException) {
                return false
            }
        }
        return false
    }

    private fun isSensitiveClip(clip: ClipData): Boolean {
        val extras = clip.description?.extras ?: return false
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            extras.getBoolean(ClipDescription.EXTRA_IS_SENSITIVE, false)
        ) {
            return true
        }
        return extras.getBoolean(LEGACY_EXTRA_IS_SENSITIVE, false)
    }

    private fun isImageClip(clip: ClipData, uri: Uri): Boolean {
        val desc = clip.description
        if (desc.hasMimeType("image/*")) return true
        for (i in 0 until desc.mimeTypeCount) {
            if (desc.getMimeType(i).startsWith("image/", ignoreCase = true)) {
                return true
            }
        }
        val resolvedType = try {
            appContext.contentResolver.getType(uri)
        } catch (_: SecurityException) {
            null
        } catch (_: IllegalArgumentException) {
            null
        }
        return resolvedType?.startsWith("image/", ignoreCase = true) == true
    }

    private fun dispatchLocalImageUri(uri: Uri, forceEmit: Boolean) {
        ioScope.launch {
            if (!running.get()) return@launch
            val encoded = decodeAndCompressImageUri(uri) ?: return@launch
            if (!running.get()) return@launch
            val sha = sha256Hex(encoded.pngBytes)
            val shouldEmit = synchronized(stateLock) {
                if (!forceEmit &&
                    (lastRemoteImageSha256 == sha || lastLocalSentImageSha256 == sha)
                ) {
                    false
                } else {
                    lastRemoteImageSha256 = null
                    lastRemoteImageUri = null
                    lastLocalSentImageSha256 = sha
                    true
                }
            }
            if (!shouldEmit) return@launch
            try {
                onLocalClipboardImageChanged(encoded.width, encoded.height, encoded.pngBytes)
            } catch (e: CancellationException) {
                throw e
            } catch (_: IllegalStateException) {
                // Session closed while dispatching clipboard image.
            }
        }
    }

    private data class EncodedPng(
        val width: Int,
        val height: Int,
        val pngBytes: ByteArray,
    )

    private fun decodeAndCompressImageUri(uri: Uri): EncodedPng? {
        val resolver = appContext.contentResolver
        val boundsOpts = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        try {
            resolver.openInputStream(uri)?.use { stream ->
                BitmapFactory.decodeStream(stream, null, boundsOpts)
            } ?: return null
        } catch (_: SecurityException) {
            return null
        } catch (_: IOException) {
            return null
        } catch (_: IllegalArgumentException) {
            return null
        }

        val rawW = boundsOpts.outWidth
        val rawH = boundsOpts.outHeight
        if (rawW <= 0 || rawH <= 0) return null

        var sampleSize = 1
        while (maxOf(rawW / sampleSize, rawH / sampleSize) > MAX_IMAGE_EDGE * 2) {
            sampleSize *= 2
        }

        var workingBitmap: Bitmap? = null
        try {
            val decodeOpts = BitmapFactory.Options().apply {
                inSampleSize = sampleSize
                inPreferredConfig = Bitmap.Config.ARGB_8888
            }
            var current: Bitmap = try {
                resolver.openInputStream(uri)?.use { stream ->
                    BitmapFactory.decodeStream(stream, null, decodeOpts)
                }
            } catch (_: SecurityException) {
                null
            } catch (_: IOException) {
                null
            } catch (_: IllegalArgumentException) {
                null
            } catch (_: OutOfMemoryError) {
                null
            } ?: return null
            workingBitmap = current

            val maxDim = maxOf(current.width, current.height)
            if (maxDim > MAX_IMAGE_EDGE) {
                val ratio = MAX_IMAGE_EDGE.toFloat() / maxDim.toFloat()
                val targetW = (current.width * ratio).toInt().coerceAtLeast(1)
                val targetH = (current.height * ratio).toInt().coerceAtLeast(1)
                val scaled = current.scale(targetW, targetH)
                if (scaled !== current) {
                    current.recycle()
                    current = scaled
                    workingBitmap = scaled
                }
            }

            for (attempt in 0..MAX_PNG_DOWNSCALE_ATTEMPTS) {
                val out = ByteArrayOutputStream()
                val ok = current.compress(Bitmap.CompressFormat.PNG, 100, out)
                if (!ok) return null
                val bytes = out.toByteArray()
                if (bytes.size <= MAX_CLIPBOARD_IMAGE_BYTES) {
                    return EncodedPng(
                        width = current.width,
                        height = current.height,
                        pngBytes = bytes,
                    )
                }
                if (attempt == MAX_PNG_DOWNSCALE_ATTEMPTS) return null
                val nextW = (current.width * 0.75f).toInt().coerceAtLeast(1)
                val nextH = (current.height * 0.75f).toInt().coerceAtLeast(1)
                if (nextW == current.width && nextH == current.height) return null
                val scaled = current.scale(nextW, nextH)
                if (scaled !== current) {
                    current.recycle()
                    current = scaled
                    workingBitmap = scaled
                }
            }
            return null
        } catch (_: OutOfMemoryError) {
            return null
        } finally {
            workingBitmap?.let { bmp ->
                if (!bmp.isRecycled) {
                    bmp.recycle()
                }
            }
        }
    }

    private fun pruneOldClipboardImages(clipDir: File, keepFile: File) {
        val files = clipDir.listFiles { f ->
            f.isFile && f.name.startsWith("velox_clip_") && f.name.endsWith(".png")
        } ?: return
        if (files.size <= MAX_CACHED_CLIPBOARD_IMAGES) return
        files.sortedByDescending { it.lastModified() }
            .drop(MAX_CACHED_CLIPBOARD_IMAGES)
            .forEach { old ->
                if (old.absolutePath != keepFile.absolutePath) {
                    old.delete()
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
        private const val CLIP_LABEL = "Appunti Velox"
        private const val CLIP_IMAGE_LABEL = "Immagine Velox"
        private const val CLIPBOARD_CACHE_SUBDIR = "clipboard"
        private const val LEGACY_EXTRA_IS_SENSITIVE = "android.content.extra.IS_SENSITIVE"
        private const val MAX_CLIPBOARD_CHARS = 2_097_152
        private const val MAX_CLIPBOARD_UTF8_BYTES = 2_097_152
        private const val MAX_CLIPBOARD_IMAGE_BYTES = 8 * 1024 * 1024
        private const val MAX_IMAGE_EDGE = 4096
        private const val MAX_PNG_DOWNSCALE_ATTEMPTS = 4
        private const val MAX_CACHED_CLIPBOARD_IMAGES = 5
        private const val FOCUS_SYNC_DELAY_MS = 120L
        private const val FORCE_SYNC_TIMEOUT_MS = 500L

        private val PNG_MAGIC = byteArrayOf(
            0x89.toByte(),
            0x50,
            0x4E,
            0x47,
            0x0D,
            0x0A,
            0x1A,
            0x0A,
        )

        private fun hasPngMagic(bytes: ByteArray): Boolean {
            if (bytes.size < PNG_MAGIC.size) return false
            for (i in PNG_MAGIC.indices) {
                if (bytes[i] != PNG_MAGIC[i]) return false
            }
            return true
        }

        private fun sha256Hex(bytes: ByteArray): String {
            val digest = MessageDigest.getInstance("SHA-256").digest(bytes)
            val sb = StringBuilder(digest.size * 2)
            for (b in digest) {
                val v = b.toInt() and 0xFF
                sb.append(HEX_CHARS[v ushr 4])
                sb.append(HEX_CHARS[v and 0x0F])
            }
            return sb.toString()
        }

        private const val HEX_CHARS = "0123456789abcdef"
    }
}
