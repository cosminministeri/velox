package com.velox.remote.video

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.SystemClock
import android.view.Surface
import com.velox.remote.ffi.FfiCodec
import java.io.IOException
import java.util.Locale

/**
 * Low-latency hardware MediaCodec video decoder bound directly to a [Surface].
 *
 * Waits for the first keyframe before queuing buffers (avoiding green macroblocks on join or
 * recovery) and releases decoded frames immediately with zero output-queue buildup.
 */
class HardwareDecoder(
    private val surface: Surface,
    val codec: FfiCodec,
    width: Int,
    height: Int,
    private val onCodecError: () -> Unit = {},
    private val onVideoSizeChanged: (width: Int, height: Int) -> Unit = { _, _ -> },
) {
    private val lock = Any()
    private val bufferInfo = MediaCodec.BufferInfo()
    private val enqueuePtsRing = LongArray(TIMING_RING_SIZE) { -1L }
    private val enqueueNsRing = LongArray(TIMING_RING_SIZE)
    private var timingRingHead: Int = 0

    @Volatile
    private var decodeMsEma: Float = 0f

    private var mediaCodec: MediaCodec? = null
    private var released: Boolean = false
    private var awaitingKeyframe: Boolean = true
    private var lastPtsUs: Long = -1L
    private var lastQueuedPtsUs: Long = -1L
    private var pendingFormatWidth: Int = 0
    private var pendingFormatHeight: Int = 0
    private var hasPendingOutput: Boolean = false
    private var idleDrainStage: Int = 0
    private var drainThread: HandlerThread? = null
    private var drainHandler: Handler? = null

    private val idleDrainRunnable = Runnable {
        drainPendingOutputFromIdleTimer()
    }

    val isReady: Boolean
        get() = synchronized(lock) { !released && mediaCodec != null }

    /**
     * Exponential moving average of hardware decode latency in milliseconds.
     * Lock-free, allocation-free read safe from any thread.
     */
    val decodeMs: Float
        get() = decodeMsEma

    init {
        val safeWidth = width.coerceAtLeast(MIN_DIMENSION)
        val safeHeight = height.coerceAtLeast(MIN_DIMENSION)
        val started = configureAndStart(safeWidth, safeHeight)
        if (started) {
            val thread = HandlerThread("velox-dec-drain").apply {
                isDaemon = true
                start()
            }
            synchronized(lock) {
                if (released) {
                    thread.quitSafely()
                } else {
                    drainThread = thread
                    drainHandler = Handler(thread.looper)
                }
            }
        } else {
            onCodecError()
        }
    }

    /**
     * Thread-safe frame submission invoked from the QUIC media callback thread.
     */
    fun submitFrame(data: ByteArray, timestampUs: Long, isKeyframe: Boolean) {
        if (data.isEmpty()) return

        var notifyCodecError = false
        var newWidth = 0
        var newHeight = 0
        val submitStartNs = SystemClock.elapsedRealtimeNanos()

        synchronized(lock) {
            val activeCodec = mediaCodec
            if (released || activeCodec == null) return

            if (awaitingKeyframe) {
                if (!isKeyframe) return
                awaitingKeyframe = false
            }

            try {
                // Drain any already-decoded frames before requesting an input slot.
                drainOutputLocked(activeCodec, submitStartNs)

                var inputIndex = activeCodec.dequeueInputBuffer(INPUT_DEQUEUE_TIMEOUT_US)
                if (inputIndex < 0) {
                    // Drain newly completed output surfaces and retry once for BOTH P-frames and
                    // keyframes so brief mobile GPU spikes do not reset the entire GOP to 0 FPS.
                    drainOutputLocked(activeCodec, submitStartNs)
                    val retryTimeoutUs = if (isKeyframe) {
                        KEYFRAME_DEQUEUE_TIMEOUT_US
                    } else {
                        INPUT_DEQUEUE_TIMEOUT_US
                    }
                    inputIndex = activeCodec.dequeueInputBuffer(retryTimeoutUs)
                }

                if (inputIndex < 0) {
                    awaitingKeyframe = true
                    hasPendingOutput = false
                    lastQueuedPtsUs = -1L
                    clearTimingRingLocked()
                    cancelIdleDrainLocked()
                    notifyCodecError = true
                } else {
                    val inputBuffer = activeCodec.getInputBuffer(inputIndex)
                    val ptsUs = nextMonotonicPtsUs(timestampUs)
                    if (inputBuffer == null || data.size > inputBuffer.capacity()) {
                        activeCodec.queueInputBuffer(inputIndex, 0, 0, ptsUs, 0)
                        awaitingKeyframe = true
                        hasPendingOutput = false
                        lastQueuedPtsUs = -1L
                        clearTimingRingLocked()
                        cancelIdleDrainLocked()
                        notifyCodecError = true
                    } else {
                        inputBuffer.clear()
                        inputBuffer.put(data)
                        val flags = if (isKeyframe) MediaCodec.BUFFER_FLAG_KEY_FRAME else 0
                        val queueNs = SystemClock.elapsedRealtimeNanos()
                        recordEnqueueTimeLocked(ptsUs, queueNs)
                        activeCodec.queueInputBuffer(inputIndex, 0, data.size, ptsUs, flags)
                        lastQueuedPtsUs = ptsUs
                        val renderedPtsUs = drainOutputLocked(activeCodec, queueNs)
                        if (renderedPtsUs >= lastQueuedPtsUs) {
                            hasPendingOutput = false
                            cancelIdleDrainLocked()
                        } else {
                            // Schedule short non-blocking idle drain passes (4ms -> 10ms -> 20ms)
                            // so low-FPS / static-desktop frames (including multi-frame decoder
                            // pipelines) render immediately instead of stalling until next frame.
                            hasPendingOutput = true
                            scheduleIdleDrainLocked(stage = 0)
                        }
                    }
                }
            } catch (e: MediaCodec.CodecException) {
                handleCodecFailureLocked(activeCodec, recoverable = e.isTransient || e.isRecoverable)
                notifyCodecError = true
            } catch (_: IllegalStateException) {
                handleCodecFailureLocked(activeCodec, recoverable = false)
                notifyCodecError = true
            }

            if (pendingFormatWidth > 0 && pendingFormatHeight > 0) {
                newWidth = pendingFormatWidth
                newHeight = pendingFormatHeight
                pendingFormatWidth = 0
                pendingFormatHeight = 0
            }
        }

        if (newWidth > 0 && newHeight > 0) {
            onVideoSizeChanged(newWidth, newHeight)
        }
        if (notifyCodecError) {
            onCodecError()
        }
    }

    /**
     * Resets the decoder to wait for the next IDR keyframe (e.g., after packet loss).
     */
    fun resetForKeyframe() {
        synchronized(lock) {
            if (released) return
            awaitingKeyframe = true
            hasPendingOutput = false
            lastQueuedPtsUs = -1L
            clearTimingRingLocked()
            cancelIdleDrainLocked()
        }
    }

    /**
     * Stops and releases the underlying [MediaCodec]. Safe to call multiple times or from any
     * thread (including synchronously inside
     * [android.view.TextureView.SurfaceTextureListener.onSurfaceTextureDestroyed]).
     */
    fun release() {
        val codecToRelease: MediaCodec?
        val threadToQuit: HandlerThread?
        synchronized(lock) {
            if (released) return
            released = true
            hasPendingOutput = false
            lastQueuedPtsUs = -1L
            cancelIdleDrainLocked()
            drainHandler = null
            threadToQuit = drainThread
            drainThread = null
            codecToRelease = mediaCodec
            mediaCodec = null
        }
        threadToQuit?.quitSafely()
        releaseCodecSafely(codecToRelease)
    }

    private fun configureAndStart(width: Int, height: Int): Boolean {
        val mime = when (codec) {
            FfiCodec.H264 -> MediaFormat.MIMETYPE_VIDEO_AVC
            FfiCodec.HEVC -> MediaFormat.MIMETYPE_VIDEO_HEVC
            FfiCodec.AV1 -> MIME_VIDEO_AV1
        }

        if (!surface.isValid) {
            synchronized(lock) {
                released = true
            }
            return false
        }

        var activeCodec: MediaCodec? = null
        val (hwNames, swNames) = findCandidateDecoderNames(mime)

        // 1. Prefer hardware-accelerated decoders first (especially critical for AV1 / 120fps).
        for (name in hwNames) {
            activeCodec = tryCreateAndConfigure(
                mime = mime,
                decoderName = name,
                width = width,
                height = height,
                includeOperatingRate = true,
            ) ?: tryCreateAndConfigure(
                mime = mime,
                decoderName = name,
                width = width,
                height = height,
                includeOperatingRate = false,
            )
            if (activeCodec != null) break
        }

        // 2. Fallback to system default decoder for MIME type.
        if (activeCodec == null) {
            activeCodec = tryCreateAndConfigure(
                mime = mime,
                decoderName = null,
                width = width,
                height = height,
                includeOperatingRate = true,
            ) ?: tryCreateAndConfigure(
                mime = mime,
                decoderName = null,
                width = width,
                height = height,
                includeOperatingRate = false,
            )
        }

        // 3. Final fallback to explicit software decoders (e.g., dav1d / c2.android.av1.decoder).
        if (activeCodec == null) {
            for (name in swNames) {
                activeCodec = tryCreateAndConfigure(
                    mime = mime,
                    decoderName = name,
                    width = width,
                    height = height,
                    includeOperatingRate = false,
                )
                if (activeCodec != null) break
            }
        }

        synchronized(lock) {
            if (released || activeCodec == null) {
                released = true
                releaseCodecSafely(activeCodec)
                return false
            }
            mediaCodec = activeCodec
            awaitingKeyframe = true
            clearTimingRingLocked()
            return true
        }
    }

    private fun findCandidateDecoderNames(mime: String): Pair<List<String>, List<String>> {
        val hw = ArrayList<String>()
        val sw = ArrayList<String>()
        val infos = try {
            MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
        } catch (_: RuntimeException) {
            return hw to sw
        }
        for (info in infos) {
            if (info.isEncoder) continue
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && info.isAlias) continue
            if (!info.supportedTypes.any { it.equals(mime, ignoreCase = true) }) continue
            if (isHardwareAcceleratedDecoder(info)) {
                hw.add(info.name)
            } else {
                sw.add(info.name)
            }
        }
        return hw to sw
    }

    private fun isHardwareAcceleratedDecoder(info: MediaCodecInfo): Boolean {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            return info.isHardwareAccelerated && !info.isSoftwareOnly
        }
        val lower = info.name.lowercase(Locale.US)
        return !lower.startsWith("omx.google.") &&
            !lower.startsWith("c2.android.") &&
            !lower.contains(".sw.")
    }

    private fun tryCreateAndConfigure(
        mime: String,
        decoderName: String?,
        width: Int,
        height: Int,
        includeOperatingRate: Boolean,
    ): MediaCodec? {
        var created: MediaCodec? = null
        return try {
            created = if (decoderName != null) {
                MediaCodec.createByCodecName(decoderName)
            } else {
                MediaCodec.createDecoderByType(mime)
            }
            val format = MediaFormat.createVideoFormat(mime, width, height).apply {
                setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, MAX_INPUT_BUFFER_BYTES)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
                }
                if (includeOperatingRate) {
                    setInteger(MediaFormat.KEY_OPERATING_RATE, Short.MAX_VALUE.toInt())
                }
                setInteger(MediaFormat.KEY_PRIORITY, 0)
            }
            created.configure(format, surface, null, 0)
            created.start()
            created
        } catch (_: IOException) {
            releaseCodecSafely(created)
            null
        } catch (_: MediaCodec.CodecException) {
            releaseCodecSafely(created)
            null
        } catch (_: IllegalArgumentException) {
            releaseCodecSafely(created)
            null
        } catch (_: IllegalStateException) {
            releaseCodecSafely(created)
            null
        }
    }

    private fun drainOutputLocked(
        activeCodec: MediaCodec,
        fallbackStartNs: Long,
    ): Long {
        var pendingRenderIndex = -1
        var pendingRenderPtsUs = -1L
        var iterations = 0
        var renderedPtsResult = -1L
        try {
            while (iterations < MAX_DRAIN_ITERATIONS) {
                iterations++
                val outputIndex = activeCodec.dequeueOutputBuffer(bufferInfo, 0L)
                when {
                    outputIndex >= 0 -> {
                        val shouldRender = bufferInfo.size > 0 &&
                            (bufferInfo.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) == 0
                        if (shouldRender) {
                            // Keep only the newest decoded frame; drop any older queued frame so
                            // SurfaceTexture never accumulates display latency.
                            val previousIndex = pendingRenderIndex
                            if (previousIndex >= 0 && pendingRenderPtsUs >= 0L) {
                                consumeEnqueueNsLocked(pendingRenderPtsUs)
                            }
                            pendingRenderIndex = outputIndex
                            pendingRenderPtsUs = bufferInfo.presentationTimeUs
                            if (previousIndex >= 0) {
                                activeCodec.releaseOutputBuffer(previousIndex, false)
                            }
                        } else {
                            activeCodec.releaseOutputBuffer(outputIndex, false)
                        }
                    }

                    outputIndex == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                        val outFormat = activeCodec.outputFormat
                        val hasCrop = outFormat.containsKey(KEY_CROP_LEFT) &&
                            outFormat.containsKey(KEY_CROP_RIGHT) &&
                            outFormat.containsKey(KEY_CROP_TOP) &&
                            outFormat.containsKey(KEY_CROP_BOTTOM)
                        val cropW = if (hasCrop) {
                            outFormat.getIntegerOrDefault(KEY_CROP_RIGHT) -
                                outFormat.getIntegerOrDefault(KEY_CROP_LEFT) + 1
                        } else {
                            0
                        }
                        val cropH = if (hasCrop) {
                            outFormat.getIntegerOrDefault(KEY_CROP_BOTTOM) -
                                outFormat.getIntegerOrDefault(KEY_CROP_TOP) + 1
                        } else {
                            0
                        }
                        val w = if (cropW > 0) cropW else outFormat.getIntegerOrDefault(MediaFormat.KEY_WIDTH)
                        val h = if (cropH > 0) cropH else outFormat.getIntegerOrDefault(MediaFormat.KEY_HEIGHT)
                        if (w > 0 && h > 0) {
                            pendingFormatWidth = w
                            pendingFormatHeight = h
                        }
                    }

                    outputIndex == MediaCodec.INFO_TRY_AGAIN_LATER -> break
                    else -> continue
                }
            }

            if (pendingRenderIndex >= 0) {
                val indexToRender = pendingRenderIndex
                val renderedPtsUs = pendingRenderPtsUs
                pendingRenderIndex = -1
                pendingRenderPtsUs = -1L
                activeCodec.releaseOutputBuffer(indexToRender, true)
                renderedPtsResult = renderedPtsUs.coerceAtLeast(0L)
                val nowNs = SystemClock.elapsedRealtimeNanos()
                val matchedNs = if (renderedPtsUs >= 0L) {
                    consumeEnqueueNsLocked(renderedPtsUs)
                } else {
                    -1L
                }
                val startNs = if (matchedNs > 0L) matchedNs else fallbackStartNs
                if (startNs > 0L) {
                    val sampleMs = (nowNs - startNs) / 1_000_000f
                    if (sampleMs.isFinite() && sampleMs in 0f..MAX_VALID_DECODE_MS) {
                        val prev = decodeMsEma
                        decodeMsEma = if (prev <= 0f) {
                            sampleMs
                        } else {
                            prev * (1f - DECODE_EMA_ALPHA) + sampleMs * DECODE_EMA_ALPHA
                        }
                    }
                }
            }
        } finally {
            if (pendingRenderIndex >= 0) {
                val leakedIndex = pendingRenderIndex
                pendingRenderIndex = -1
                try {
                    activeCodec.releaseOutputBuffer(leakedIndex, false)
                } catch (_: MediaCodec.CodecException) {
                    // Codec already in error state; caller will flush or recreate.
                } catch (_: IllegalStateException) {
                    // Codec already stopped or released.
                }
            }
        }
        return renderedPtsResult
    }

    private fun scheduleIdleDrainLocked(stage: Int) {
        val handler = drainHandler ?: return
        if (released || stage !in IDLE_DRAIN_DELAYS_MS.indices) return
        idleDrainStage = stage
        handler.removeCallbacks(idleDrainRunnable)
        handler.postDelayed(idleDrainRunnable, IDLE_DRAIN_DELAYS_MS[stage])
    }

    private fun cancelIdleDrainLocked() {
        idleDrainStage = 0
        drainHandler?.removeCallbacks(idleDrainRunnable)
    }

    private fun drainPendingOutputFromIdleTimer() {
        var newWidth = 0
        var newHeight = 0
        var notifyCodecError = false

        synchronized(lock) {
            val activeCodec = mediaCodec
            if (released || activeCodec == null || !hasPendingOutput) return
            try {
                // Pass fallbackStartNs = -1L so timing-ring misses never inject synthetic 0ms samples.
                val renderedPtsUs = drainOutputLocked(activeCodec, -1L)
                val targetPts = lastQueuedPtsUs
                when {
                    renderedPtsUs >= 0L && (targetPts < 0L || renderedPtsUs >= targetPts) -> {
                        hasPendingOutput = false
                        idleDrainStage = 0
                    }
                    renderedPtsUs >= 0L -> {
                        // Drained an older pipelined frame; keep polling for `lastQueuedPtsUs`.
                        scheduleIdleDrainLocked(stage = 0)
                    }
                    else -> {
                        val nextStage = idleDrainStage + 1
                        if (nextStage in IDLE_DRAIN_DELAYS_MS.indices) {
                            scheduleIdleDrainLocked(nextStage)
                        } else {
                            hasPendingOutput = false
                            idleDrainStage = 0
                        }
                    }
                }
            } catch (e: MediaCodec.CodecException) {
                handleCodecFailureLocked(activeCodec, recoverable = e.isTransient || e.isRecoverable)
                notifyCodecError = true
            } catch (_: IllegalStateException) {
                handleCodecFailureLocked(activeCodec, recoverable = false)
                notifyCodecError = true
            }

            if (pendingFormatWidth > 0 && pendingFormatHeight > 0) {
                newWidth = pendingFormatWidth
                newHeight = pendingFormatHeight
                pendingFormatWidth = 0
                pendingFormatHeight = 0
            }
        }

        if (newWidth > 0 && newHeight > 0) {
            onVideoSizeChanged(newWidth, newHeight)
        }
        if (notifyCodecError) {
            onCodecError()
        }
    }

    private fun handleCodecFailureLocked(activeCodec: MediaCodec, recoverable: Boolean) {
        awaitingKeyframe = true
        hasPendingOutput = false
        lastQueuedPtsUs = -1L
        clearTimingRingLocked()
        cancelIdleDrainLocked()
        if (recoverable) {
            val flushed = try {
                activeCodec.flush()
                true
            } catch (_: MediaCodec.CodecException) {
                false
            } catch (_: IllegalStateException) {
                false
            }
            if (flushed) return
        }

        val threadToQuit = drainThread
        drainHandler = null
        drainThread = null
        mediaCodec = null
        released = true
        threadToQuit?.quitSafely()
        releaseCodecSafely(activeCodec)
    }

    private fun recordEnqueueTimeLocked(ptsUs: Long, nowNs: Long) {
        val idx = timingRingHead
        enqueuePtsRing[idx] = ptsUs
        enqueueNsRing[idx] = nowNs
        timingRingHead = (idx + 1) and TIMING_RING_MASK
    }

    private fun consumeEnqueueNsLocked(ptsUs: Long): Long {
        for (i in 0 until TIMING_RING_SIZE) {
            if (enqueuePtsRing[i] == ptsUs) {
                enqueuePtsRing[i] = -1L
                return enqueueNsRing[i]
            }
        }
        return -1L
    }

    private fun clearTimingRingLocked() {
        for (i in 0 until TIMING_RING_SIZE) {
            enqueuePtsRing[i] = -1L
        }
        timingRingHead = 0
    }

    private fun nextMonotonicPtsUs(candidateUs: Long): Long {
        val sanitized = candidateUs.coerceAtLeast(0L)
        val next = if (lastPtsUs < 0L || sanitized > lastPtsUs) {
            sanitized
        } else {
            lastPtsUs + 1L
        }
        lastPtsUs = next
        return next
    }

    private fun MediaFormat.getIntegerOrDefault(key: String): Int {
        return if (containsKey(key)) {
            try {
                getInteger(key)
            } catch (_: ClassCastException) {
                0
            } catch (_: NullPointerException) {
                0
            }
        } else {
            0
        }
    }

    private fun releaseCodecSafely(codec: MediaCodec?) {
        if (codec == null) return
        try {
            codec.stop()
        } catch (_: MediaCodec.CodecException) {
            // Codec was already in an error or unstarted state.
        } catch (_: IllegalStateException) {
            // Codec was not running.
        }
        try {
            codec.release()
        } catch (_: MediaCodec.CodecException) {
            // Best-effort cleanup.
        } catch (_: IllegalStateException) {
            // Best-effort cleanup.
        }
    }

    private companion object {
        private const val MIN_DIMENSION = 16
        private const val MAX_INPUT_BUFFER_BYTES = 2 * 1024 * 1024
        private const val INPUT_DEQUEUE_TIMEOUT_US = 12_000L
        private const val KEYFRAME_DEQUEUE_TIMEOUT_US = 25_000L
        private const val MAX_DRAIN_ITERATIONS = 32
        private const val TIMING_RING_SIZE = 16
        private const val TIMING_RING_MASK = TIMING_RING_SIZE - 1
        private const val DECODE_EMA_ALPHA = 0.2f
        private const val MAX_VALID_DECODE_MS = 500f
        private val IDLE_DRAIN_DELAYS_MS = longArrayOf(4L, 10L, 20L)
        private const val KEY_CROP_LEFT = "crop-left"
        private const val KEY_CROP_RIGHT = "crop-right"
        private const val KEY_CROP_TOP = "crop-top"
        private const val KEY_CROP_BOTTOM = "crop-bottom"
        private const val MIME_VIDEO_AV1 = "video/av01"
    }
}
