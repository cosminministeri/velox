package com.velox.remote.host

import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.projection.MediaProjection
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.Surface
import com.velox.remote.i18n.tr
import java.io.IOException
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Hardware H.264 screen encoder driven by Android [MediaProjection] + [VirtualDisplay]
 * into a [MediaCodec] `COLOR_FormatSurface` encoder.
 *
 * Emits self-contained Annex-B frames (prepending cached SPS/PPS on IDR keyframes) on a
 * dedicated drain thread and supports live IDR requests and adaptive bitrate updates.
 */
class ScreenEncoder(
    private val mediaProjection: MediaProjection,
    rawWidth: Int,
    rawHeight: Int,
    private val densityDpi: Int,
    private val fps: Int = DEFAULT_FPS,
    private val onFrame: (frameId: UInt, timestampUs: UInt, isKeyframe: Boolean, data: ByteArray) -> Unit,
    private val onProjectionStopped: () -> Unit = {},
) {
    val encodedWidth: Int
    val encodedHeight: Int

    private val codecLock = Any()
    private val running = AtomicBoolean(false)
    private val stopped = AtomicBoolean(false)
    private val mainHandler = Handler(Looper.getMainLooper())

    private var encoder: MediaCodec? = null
    private var inputSurface: Surface? = null
    private var virtualDisplay: VirtualDisplay? = null
    private var drainThread: Thread? = null
    private var projectionCallbackRegistered: Boolean = false

    private val projectionCallback = object : MediaProjection.Callback() {
        override fun onStop() {
            running.set(false)
            onProjectionStopped()
        }
    }

    init {
        val (w, h) = computeEncodedSize(rawWidth, rawHeight)
        encodedWidth = w
        encodedHeight = h
    }

    /**
     * Configures and starts the hardware H.264 encoder and virtual display.
     *
     * Throws [IOException] or [IllegalStateException] if hardware encoding cannot initialize.
     */
    @Throws(IOException::class, IllegalStateException::class, SecurityException::class)
    fun start() {
        if (stopped.get() || !running.compareAndSet(false, true)) return

        var createdEncoder: MediaCodec? = null
        var createdSurface: Surface? = null
        var createdDisplay: VirtualDisplay? = null
        var attached = false

        try {
            // Mandatory on Android 14+ (API 34+) before calling createVirtualDisplay().
            mediaProjection.registerCallback(projectionCallback, mainHandler)
            val callbackAccepted = synchronized(codecLock) {
                if (stopped.get() || !running.get()) {
                    false
                } else {
                    projectionCallbackRegistered = true
                    true
                }
            }
            if (!callbackAccepted) {
                try {
                    mediaProjection.unregisterCallback(projectionCallback)
                } catch (_: IllegalStateException) {
                    // Already stopped.
                }
                running.set(false)
                return
            }

            val codec = createAndConfigureEncoder()
            createdEncoder = codec
            val surface = codec.createInputSurface()
            createdSurface = surface
            codec.start()

            val safeDpi = densityDpi.coerceIn(120, 640)
            val display = mediaProjection.createVirtualDisplay(
                VIRTUAL_DISPLAY_NAME,
                encodedWidth,
                encodedHeight,
                safeDpi,
                DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
                surface,
                null,
                null,
            ) ?: throw IllegalStateException(tr("Impossibile creare il display virtuale MediaProjection"))
            createdDisplay = display

            val started = synchronized(codecLock) {
                if (stopped.get() || !running.get()) {
                    false
                } else {
                    encoder = codec
                    inputSurface = surface
                    virtualDisplay = display
                    attached = true
                    val thread = Thread(
                        { drainLoop(codec) },
                        "VeloxScreenEncoderDrain",
                    ).apply {
                        isDaemon = true
                    }
                    drainThread = thread
                    thread.start()
                    true
                }
            }

            if (!started) {
                releaseUnattachedLocals(createdDisplay, createdEncoder, createdSurface)
                stop()
            }
        } catch (e: IOException) {
            if (!attached) {
                releaseUnattachedLocals(createdDisplay, createdEncoder, createdSurface)
            }
            stop()
            throw e
        } catch (e: IllegalStateException) {
            if (!attached) {
                releaseUnattachedLocals(createdDisplay, createdEncoder, createdSurface)
            }
            stop()
            throw e
        } catch (e: SecurityException) {
            if (!attached) {
                releaseUnattachedLocals(createdDisplay, createdEncoder, createdSurface)
            }
            stop()
            throw e
        } catch (e: IllegalArgumentException) {
            if (!attached) {
                releaseUnattachedLocals(createdDisplay, createdEncoder, createdSurface)
            }
            stop()
            throw IllegalStateException(tr("Il codificatore hardware H.264 ha rifiutato la configurazione"), e)
        }
    }

    /**
     * Requests an immediate IDR sync frame from the hardware encoder.
     */
    fun requestSyncFrame() {
        synchronized(codecLock) {
            val active = encoder ?: return
            if (!running.get()) return
            try {
                val params = Bundle().apply {
                    putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)
                }
                active.setParameters(params)
            } catch (_: IllegalStateException) {
                // Encoder stopped concurrently.
            }
        }
    }

    /**
     * Dynamically adjusts target video bitrate (in kbps) in response to ABR hints.
     */
    fun updateBitrateKbps(kbps: Int) {
        val clampedKbps = kbps.coerceIn(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS)
        val bitrateBps = clampedKbps * 1_000
        synchronized(codecLock) {
            val active = encoder ?: return
            if (!running.get()) return
            try {
                val params = Bundle().apply {
                    putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, bitrateBps)
                }
                active.setParameters(params)
            } catch (_: IllegalStateException) {
                // Encoder stopped concurrently.
            }
        }
    }

    /**
     * Stops encoding and cleanly releases [VirtualDisplay], [Surface], [MediaCodec], and
     * [MediaProjection]. Idempotent and safe from any thread.
     */
    fun stop() {
        val wasRunning = running.getAndSet(false)
        if (!stopped.compareAndSet(false, true)) return

        val displayToRelease: VirtualDisplay?
        val surfaceToRelease: Surface?
        val codecToRelease: MediaCodec?
        val threadToJoin: Thread?
        val shouldUnregisterCallback: Boolean

        synchronized(codecLock) {
            displayToRelease = virtualDisplay
            surfaceToRelease = inputSurface
            codecToRelease = encoder
            threadToJoin = drainThread
            shouldUnregisterCallback = projectionCallbackRegistered
            virtualDisplay = null
            inputSurface = null
            encoder = null
            drainThread = null
            projectionCallbackRegistered = false
        }

        // 1. Release VirtualDisplay first so no new frames enter the encoder surface.
        try {
            displayToRelease?.release()
        } catch (_: IllegalStateException) {
            // Best-effort cleanup.
        }

        // 2. Signal EOS if encoder was running, then wait for drainThread to exit before touching codec.
        if (codecToRelease != null && (wasRunning || threadToJoin != null)) {
            try {
                codecToRelease.signalEndOfInputStream()
            } catch (_: MediaCodec.CodecException) {
                // Encoder already in error or stopped state.
            } catch (_: IllegalStateException) {
                // Encoder not in executing state.
            }
        }

        if (threadToJoin != null && threadToJoin !== Thread.currentThread()) {
            try {
                threadToJoin.join(DRAIN_JOIN_TIMEOUT_MS)
                if (threadToJoin.isAlive) {
                    threadToJoin.interrupt()
                    threadToJoin.join(DRAIN_INTERRUPT_JOIN_TIMEOUT_MS)
                }
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
            }
        }

        // 3. Stop and release MediaCodec after drainThread has stopped.
        releaseCodecSafely(codecToRelease)

        // 4. Release input Surface strictly AFTER MediaCodec.release().
        try {
            surfaceToRelease?.release()
        } catch (_: IllegalStateException) {
            // Best-effort cleanup.
        }

        // 5. Unregister MediaProjection.Callback and stop MediaProjection.
        if (shouldUnregisterCallback) {
            try {
                mediaProjection.unregisterCallback(projectionCallback)
            } catch (_: IllegalStateException) {
                // Already stopped.
            }
        }
        try {
            mediaProjection.stop()
        } catch (_: IllegalStateException) {
            // Already stopped.
        }
    }

    private data class EncoderTuning(
        val useCbr: Boolean,
        val includeLatencyKey: Boolean,
        val includeOperatingRate: Boolean,
    )

    private fun createAndConfigureEncoder(): MediaCodec {
        val canUseLatencyKey = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R
        val attempts = buildList {
            if (canUseLatencyKey) {
                add(EncoderTuning(useCbr = true, includeLatencyKey = true, includeOperatingRate = true))
                add(EncoderTuning(useCbr = true, includeLatencyKey = true, includeOperatingRate = false))
            }
            add(EncoderTuning(useCbr = true, includeLatencyKey = false, includeOperatingRate = true))
            add(EncoderTuning(useCbr = true, includeLatencyKey = false, includeOperatingRate = false))
            if (canUseLatencyKey) {
                add(EncoderTuning(useCbr = false, includeLatencyKey = true, includeOperatingRate = false))
            }
            add(EncoderTuning(useCbr = false, includeLatencyKey = false, includeOperatingRate = false))
        }
        for (tuning in attempts) {
            val configured = tryConfigureEncoder(tuning)
            if (configured != null) return configured
        }
        throw IllegalStateException(tr("Impossibile configurare il codificatore hardware video/avc"))
    }

    private fun tryConfigureEncoder(tuning: EncoderTuning): MediaCodec? {
        var created: MediaCodec? = null
        return try {
            val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
            created = codec
            val targetFps = fps.coerceIn(15, 60)
            val useCbrMode = tuning.useCbr && supportsBitrateModeCbr(codec)
            val format = MediaFormat.createVideoFormat(
                MediaFormat.MIMETYPE_VIDEO_AVC,
                encodedWidth,
                encodedHeight,
            ).apply {
                setInteger(
                    MediaFormat.KEY_COLOR_FORMAT,
                    MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface,
                )
                setInteger(MediaFormat.KEY_BIT_RATE, INITIAL_BITRATE_BPS)
                setInteger(MediaFormat.KEY_FRAME_RATE, targetFps)
                setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, I_FRAME_INTERVAL_SEC)
                if (useCbrMode) {
                    setInteger(
                        MediaFormat.KEY_BITRATE_MODE,
                        MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR,
                    )
                }
                if (tuning.includeLatencyKey && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    setInteger(MediaFormat.KEY_LATENCY, LOW_LATENCY_FRAME_DEPTH)
                }
                if (tuning.includeOperatingRate) {
                    setInteger(MediaFormat.KEY_OPERATING_RATE, targetFps)
                }
                setInteger(MediaFormat.KEY_PRIORITY, 0)
                setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, REPEAT_FRAME_AFTER_US)
            }
            codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            codec
        } catch (_: IOException) {
            releaseQuietly(created)
            null
        } catch (_: MediaCodec.CodecException) {
            releaseQuietly(created)
            null
        } catch (_: IllegalArgumentException) {
            releaseQuietly(created)
            null
        } catch (_: IllegalStateException) {
            releaseQuietly(created)
            null
        }
    }

    private fun supportsBitrateModeCbr(codec: MediaCodec): Boolean {
        return try {
            codec.codecInfo
                .getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_AVC)
                .encoderCapabilities
                ?.isBitrateModeSupported(MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR) == true
        } catch (_: IllegalArgumentException) {
            false
        } catch (_: IllegalStateException) {
            false
        }
    }

    private fun drainLoop(activeEncoder: MediaCodec) {
        val bufferInfo = MediaCodec.BufferInfo()
        var frameId = 1u
        var cachedCodecConfig: ByteArray? = null

        while (running.get() && !Thread.currentThread().isInterrupted) {
            val outIndex = try {
                activeEncoder.dequeueOutputBuffer(bufferInfo, DRAIN_TIMEOUT_US)
            } catch (_: MediaCodec.CodecException) {
                break
            } catch (_: IllegalStateException) {
                break
            }

            if (outIndex < 0) {
                continue
            }

            var reachedEos = false
            try {
                reachedEos = (bufferInfo.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0
                if (bufferInfo.size > 0) {
                    val outBuffer = activeEncoder.getOutputBuffer(outIndex)
                    if (outBuffer != null) {
                        outBuffer.position(bufferInfo.offset)
                        outBuffer.limit(bufferInfo.offset + bufferInfo.size)
                        val chunk = ByteArray(bufferInfo.size)
                        outBuffer.get(chunk)

                        val isCodecConfig =
                            (bufferInfo.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0
                        if (isCodecConfig) {
                            cachedCodecConfig = chunk
                        } else {
                            val isKeyframe =
                                (bufferInfo.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0
                            val config = cachedCodecConfig
                            val payload = if (isKeyframe && config != null && !containsSpsNal(chunk)) {
                                ByteArray(config.size + chunk.size).also { merged ->
                                    System.arraycopy(config, 0, merged, 0, config.size)
                                    System.arraycopy(chunk, 0, merged, config.size, chunk.size)
                                }
                            } else {
                                chunk
                            }
                            val ptsU32 = (bufferInfo.presentationTimeUs and 0xFFFF_FFFFL).toUInt()
                            onFrame(frameId, ptsU32, isKeyframe, payload)
                            frameId += 1u
                            if (frameId == 0u) frameId = 1u
                        }
                    }
                }
            } catch (_: MediaCodec.CodecException) {
                break
            } catch (_: IllegalStateException) {
                break
            } finally {
                try {
                    activeEncoder.releaseOutputBuffer(outIndex, false)
                } catch (_: MediaCodec.CodecException) {
                    // Stopping.
                } catch (_: IllegalStateException) {
                    // Stopping.
                }
            }
            if (reachedEos) {
                break
            }
        }
    }

    private fun containsSpsNal(data: ByteArray): Boolean {
        if (data.size < 5) return false
        val limit = minOf(data.size - 4, 64)
        for (i in 0 until limit) {
            if (data[i] == 0.toByte() && data[i + 1] == 0.toByte()) {
                val nalIndex = when {
                    data[i + 2] == 1.toByte() -> i + 3
                    data[i + 2] == 0.toByte() && data[i + 3] == 1.toByte() -> i + 4
                    else -> -1
                }
                if (nalIndex in data.indices) {
                    val nalType = data[nalIndex].toInt() and 0x1F
                    if (nalType == H264_NAL_SPS) return true
                }
            }
        }
        return false
    }

    private fun releaseUnattachedLocals(
        display: VirtualDisplay?,
        codec: MediaCodec?,
        surface: Surface?,
    ) {
        try {
            display?.release()
        } catch (_: IllegalStateException) {
            // Best-effort cleanup.
        }
        releaseCodecSafely(codec)
        try {
            surface?.release()
        } catch (_: IllegalStateException) {
            // Best-effort cleanup.
        }
    }

    private fun releaseCodecSafely(codec: MediaCodec?) {
        if (codec == null) return
        try {
            codec.stop()
        } catch (_: MediaCodec.CodecException) {
            // Already stopped or error state.
        } catch (_: IllegalStateException) {
            // Already stopped or unstarted.
        }
        try {
            codec.release()
        } catch (_: MediaCodec.CodecException) {
            // Best-effort cleanup.
        } catch (_: IllegalStateException) {
            // Best-effort cleanup.
        }
    }

    private fun releaseQuietly(codec: MediaCodec?) {
        if (codec == null) return
        try {
            codec.release()
        } catch (_: IllegalStateException) {
            // Best-effort cleanup.
        }
    }

    companion object {
        const val DEFAULT_FPS = 60
        private const val INITIAL_BITRATE_BPS = 4_000_000
        private const val MIN_BITRATE_KBPS = 500
        private const val MAX_BITRATE_KBPS = 25_000
        private const val I_FRAME_INTERVAL_SEC = 5
        private const val LOW_LATENCY_FRAME_DEPTH = 1
        private const val REPEAT_FRAME_AFTER_US = 100_000L
        private const val DRAIN_TIMEOUT_US = 10_000L
        private const val DRAIN_JOIN_TIMEOUT_MS = 350L
        private const val DRAIN_INTERRUPT_JOIN_TIMEOUT_MS = 150L
        private const val MAX_SHORT_SIDE = 1080
        private const val MAX_LONG_SIDE = 1920
        private const val MIN_DIM = 16
        private const val H264_NAL_SPS = 7
        private const val VIRTUAL_DISPLAY_NAME = "VeloxScreenHost"

        /**
         * Scales raw display dimensions into even-aligned resolution capped at 1080p while
         * preserving portrait or landscape aspect ratio.
         */
        fun computeEncodedSize(rawWidth: Int, rawHeight: Int): Pair<Int, Int> {
            val w = rawWidth.coerceAtLeast(MIN_DIM)
            val h = rawHeight.coerceAtLeast(MIN_DIM)
            val shortSide = minOf(w, h)
            val longSide = maxOf(w, h)
            val scale = minOf(
                1f,
                MAX_SHORT_SIDE.toFloat() / shortSide.toFloat(),
                MAX_LONG_SIDE.toFloat() / longSide.toFloat(),
            )
            val scaledW = ((w * scale).toInt() and 0xFFFE).coerceAtLeast(MIN_DIM)
            val scaledH = ((h * scale).toInt() and 0xFFFE).coerceAtLeast(MIN_DIM)
            return scaledW to scaledH
        }
    }
}
