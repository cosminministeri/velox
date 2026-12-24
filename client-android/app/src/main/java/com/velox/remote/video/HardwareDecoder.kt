package com.velox.remote.video

import android.media.MediaCodec
import android.media.MediaFormat
import android.os.Build
import android.view.Surface
import com.velox.remote.ffi.FfiCodec
import java.io.IOException

/**
 * Low-latency hardware MediaCodec video decoder bound directly to a [Surface].
 *
 * Waits for the first keyframe before queuing buffers (avoiding green macroblocks on join or
 * recovery) and releases decoded frames immediately with zero output-queue buildup.
 */
class HardwareDecoder(
    private val surface: Surface,
    private val codec: FfiCodec,
    width: Int,
    height: Int,
    private val onCodecError: () -> Unit = {},
    private val onVideoSizeChanged: (width: Int, height: Int) -> Unit = { _, _ -> },
) {
    private val lock = Any()
    private val bufferInfo = MediaCodec.BufferInfo()

    private var mediaCodec: MediaCodec? = null
    private var released: Boolean = false
    private var awaitingKeyframe: Boolean = true
    private var lastPtsUs: Long = -1L

    val isReady: Boolean
        get() = synchronized(lock) { !released && mediaCodec != null }

    init {
        val safeWidth = width.coerceAtLeast(MIN_DIMENSION)
        val safeHeight = height.coerceAtLeast(MIN_DIMENSION)
        val started = configureAndStart(safeWidth, safeHeight)
        if (!started) {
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

        synchronized(lock) {
            val activeCodec = mediaCodec
            if (released || activeCodec == null) return

            if (awaitingKeyframe) {
                if (!isKeyframe) return
                awaitingKeyframe = false
            }

            try {
                // Drain any already-decoded frames before requesting an input slot.
                drainOutputLocked(activeCodec) { w, h ->
                    newWidth = w
                    newHeight = h
                }

                var inputIndex = activeCodec.dequeueInputBuffer(INPUT_DEQUEUE_TIMEOUT_US)
                if (inputIndex < 0 && isKeyframe) {
                    drainOutputLocked(activeCodec) { w, h ->
                        newWidth = w
                        newHeight = h
                    }
                    inputIndex = activeCodec.dequeueInputBuffer(KEYFRAME_DEQUEUE_TIMEOUT_US)
                }

                if (inputIndex < 0) {
                    awaitingKeyframe = true
                    notifyCodecError = true
                } else {
                    val inputBuffer = activeCodec.getInputBuffer(inputIndex)
                    val ptsUs = nextMonotonicPtsUs(timestampUs)
                    if (inputBuffer == null || data.size > inputBuffer.capacity()) {
                        activeCodec.queueInputBuffer(inputIndex, 0, 0, ptsUs, 0)
                        awaitingKeyframe = true
                        notifyCodecError = true
                    } else {
                        inputBuffer.clear()
                        inputBuffer.put(data)
                        val flags = if (isKeyframe) MediaCodec.BUFFER_FLAG_KEY_FRAME else 0
                        activeCodec.queueInputBuffer(inputIndex, 0, data.size, ptsUs, flags)
                    }

                    drainOutputLocked(activeCodec) { w, h ->
                        newWidth = w
                        newHeight = h
                    }
                }
            } catch (e: MediaCodec.CodecException) {
                handleCodecFailureLocked(activeCodec, recoverable = e.isTransient || e.isRecoverable)
                notifyCodecError = true
            } catch (_: IllegalStateException) {
                handleCodecFailureLocked(activeCodec, recoverable = false)
                notifyCodecError = true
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
        }
    }

    /**
     * Stops and releases the underlying [MediaCodec]. Safe to call multiple times or from any
     * thread (including synchronously inside
     * [android.view.TextureView.SurfaceTextureListener.onSurfaceTextureDestroyed]).
     */
    fun release() {
        val codecToRelease: MediaCodec?
        synchronized(lock) {
            if (released) return
            released = true
            codecToRelease = mediaCodec
            mediaCodec = null
        }
        releaseCodecSafely(codecToRelease)
    }

    private fun configureAndStart(width: Int, height: Int): Boolean {
        val mime = when (codec) {
            FfiCodec.H264 -> MediaFormat.MIMETYPE_VIDEO_AVC
            FfiCodec.HEVC -> MediaFormat.MIMETYPE_VIDEO_HEVC
        }

        if (!surface.isValid) {
            synchronized(lock) {
                released = true
            }
            return false
        }

        val firstAttempt = tryCreateAndConfigure(
            mime = mime,
            width = width,
            height = height,
            includeOperatingRate = true,
        )
        val activeCodec = firstAttempt ?: tryCreateAndConfigure(
            mime = mime,
            width = width,
            height = height,
            includeOperatingRate = false,
        )

        synchronized(lock) {
            if (released || activeCodec == null) {
                released = true
                releaseCodecSafely(activeCodec)
                return false
            }
            mediaCodec = activeCodec
            awaitingKeyframe = true
            return true
        }
    }

    private fun tryCreateAndConfigure(
        mime: String,
        width: Int,
        height: Int,
        includeOperatingRate: Boolean,
    ): MediaCodec? {
        var created: MediaCodec? = null
        return try {
            created = MediaCodec.createDecoderByType(mime)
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
        onFormatSize: (Int, Int) -> Unit,
    ) {
        var pendingRenderIndex = -1
        var iterations = 0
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
                            pendingRenderIndex = outputIndex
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
                            onFormatSize(w, h)
                        }
                    }

                    outputIndex == MediaCodec.INFO_TRY_AGAIN_LATER -> break
                    else -> continue
                }
            }

            if (pendingRenderIndex >= 0) {
                val indexToRender = pendingRenderIndex
                pendingRenderIndex = -1
                activeCodec.releaseOutputBuffer(indexToRender, true)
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
    }

    private fun handleCodecFailureLocked(activeCodec: MediaCodec, recoverable: Boolean) {
        awaitingKeyframe = true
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

        mediaCodec = null
        released = true
        releaseCodecSafely(activeCodec)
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
        private const val INPUT_DEQUEUE_TIMEOUT_US = 2_000L
        private const val KEYFRAME_DEQUEUE_TIMEOUT_US = 5_000L
        private const val MAX_DRAIN_ITERATIONS = 32
        private const val KEY_CROP_LEFT = "crop-left"
        private const val KEY_CROP_RIGHT = "crop-right"
        private const val KEY_CROP_TOP = "crop-top"
        private const val KEY_CROP_BOTTOM = "crop-bottom"
    }
}
