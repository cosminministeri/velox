package com.velox.remote.bridge

import com.velox.remote.audio.AudioPlayer
import com.velox.remote.ffi.ClientSessionCallback
import com.velox.remote.ffi.FfiCodec
import com.velox.remote.ffi.FfiException
import com.velox.remote.ffi.FfiQualityProfile
import com.velox.remote.ffi.FfiSessionStats
import com.velox.remote.ffi.FfiVideoFrame
import com.velox.remote.ffi.FfiWelcomeInfo
import com.velox.remote.ffi.VeloxClientHandle
import com.velox.remote.video.HardwareDecoder
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import android.os.SystemClock
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * Thread-safe bridge between the UniFFI [VeloxClientHandle] / [ClientSessionCallback] and
 * Android UI / media sinks ([HardwareDecoder], [AudioPlayer], [ClipboardSync]).
 *
 * Ensures zero race conditions between handshake completion and `TextureView` creation,
 * and guarantees idempotent resource release on disconnect or Activity disposal.
 */
class ActiveClientSession private constructor(
    val hostLabel: String,
    initialProfile: FfiQualityProfile,
) {
    private val closed = AtomicBoolean(false)
    private val lastKeyframeRequestMs = AtomicLong(0L)
    private val sinkLock = Any()
    private val ptsLock = Any()
    private var ptsEpochUs: Long = 0L
    private var lastRawPtsUs: Long = -1L

    @Volatile
    private var decoder: HardwareDecoder? = null

    @Volatile
    private var audioPlayer: AudioPlayer? = null

    @Volatile
    private var clipboardSync: ClipboardSync? = null

    lateinit var handle: VeloxClientHandle
        private set

    lateinit var welcome: FfiWelcomeInfo
        private set

    private val _stats = MutableStateFlow<FfiSessionStats?>(null)
    val stats: StateFlow<FfiSessionStats?> = _stats.asStateFlow()

    private val _disconnectReason = MutableStateFlow<String?>(null)
    val disconnectReason: StateFlow<String?> = _disconnectReason.asStateFlow()

    private val _qualityProfile = MutableStateFlow(initialProfile)
    val qualityProfile: StateFlow<FfiQualityProfile> = _qualityProfile.asStateFlow()

    private val _videoSize = MutableStateFlow(
        profileTarget(initialProfile).let { it.maxWidth to it.maxHeight },
    )
    val videoSize: StateFlow<Pair<Int, Int>> = _videoSize.asStateFlow()

    private val _activeCodec = MutableStateFlow(FfiCodec.H264)
    val activeCodec: StateFlow<FfiCodec> = _activeCodec.asStateFlow()

    val isClosed: Boolean
        get() = closed.get()

    val hasDecoder: Boolean
        get() = synchronized(sinkLock) { decoder?.isReady == true }

    private val callback = object : ClientSessionCallback {
        override fun onVideoFrame(frame: FfiVideoFrame) {
            if (closed.get()) return
            val mismatched: HardwareDecoder? = synchronized(sinkLock) {
                if (frame.codec != _activeCodec.value) {
                    _activeCodec.value = frame.codec
                }
                val current = decoder
                if (current != null && current.codec != frame.codec) {
                    decoder = null
                    current
                } else {
                    null
                }
            }
            if (mismatched != null) {
                mismatched.release()
                return
            }
            val active = decoder ?: return
            if (active.codec != frame.codec) return
            val unwrappedPts = unwrapTimestampUs(frame.timestampUs)
            active.submitFrame(
                data = frame.data,
                timestampUs = unwrappedPts,
                isKeyframe = frame.isKeyframe,
            )
        }

        override fun onAudioPcm(pcmLeBytes: ByteArray, sampleRate: UInt, channels: UByte) {
            if (closed.get()) return
            audioPlayer?.writePcm(
                pcmLeBytes = pcmLeBytes,
                sampleRate = sampleRate.toInt(),
                channels = channels.toInt(),
            )
        }

        override fun onClipboard(text: String) {
            if (closed.get()) return
            clipboardSync?.applyRemoteClipboard(text)
        }

        override fun onStats(stats: FfiSessionStats) {
            if (closed.get()) return
            _stats.value = stats
        }

        override fun onDisconnected(reason: String) {
            val cleaned = reason.trim().ifEmpty { "Connection closed by host" }
            _disconnectReason.value = cleaned
        }
    }

    fun attachDecoder(newDecoder: HardwareDecoder?) {
        val previous: HardwareDecoder?
        val rejectNew: Boolean
        synchronized(sinkLock) {
            previous = decoder
            if (closed.get() || (newDecoder != null && newDecoder.codec != _activeCodec.value)) {
                if (closed.get()) {
                    decoder = null
                }
                rejectNew = true
            } else {
                decoder = newDecoder
                rejectNew = false
            }
        }
        if (previous != null && previous !== newDecoder && (!rejectNew || closed.get())) {
            previous.release()
        }
        if (rejectNew) {
            newDecoder?.release()
        }
    }

    fun detachDecoder(expected: HardwareDecoder? = null) {
        val toRelease: HardwareDecoder? = synchronized(sinkLock) {
            val current = decoder
            if (current == null || (expected != null && current !== expected)) {
                null
            } else {
                decoder = null
                current
            }
        }
        toRelease?.release()
    }

    fun attachAudioPlayer(player: AudioPlayer?) {
        val previous: AudioPlayer?
        val rejectNew: Boolean
        synchronized(sinkLock) {
            previous = audioPlayer
            if (closed.get()) {
                audioPlayer = null
                rejectNew = true
            } else {
                audioPlayer = player
                rejectNew = false
            }
        }
        if (previous != null && previous !== player) {
            previous.release()
        }
        if (rejectNew) {
            player?.release()
        }
    }

    fun detachAudioPlayer() {
        val toRelease: AudioPlayer? = synchronized(sinkLock) {
            val current = audioPlayer ?: return@synchronized null
            audioPlayer = null
            current
        }
        toRelease?.release()
    }

    fun attachClipboardSync(sync: ClipboardSync?) {
        val previous: ClipboardSync?
        val rejectNew: Boolean
        synchronized(sinkLock) {
            previous = clipboardSync
            if (closed.get()) {
                clipboardSync = null
                rejectNew = true
            } else {
                clipboardSync = sync
                rejectNew = false
                sync?.start()
            }
        }
        if (previous != null && previous !== sync) {
            previous.stop()
        }
        if (rejectNew) {
            sync?.stop()
        }
    }

    fun detachClipboardSync() {
        val toStop: ClipboardSync? = synchronized(sinkLock) {
            val current = clipboardSync ?: return@synchronized null
            clipboardSync = null
            current
        }
        toStop?.stop()
    }

    fun updateVideoSize(width: Int, height: Int) {
        if (width > 0 && height > 0) {
            _videoSize.value = width to height
        }
    }

    fun requestKeyframeSafe(force: Boolean = false) {
        if (closed.get()) return
        val now = SystemClock.elapsedRealtime()
        if (!force) {
            val prev = lastKeyframeRequestMs.get()
            if (now - prev < KEYFRAME_REQUEST_COOLDOWN_MS) return
            if (!lastKeyframeRequestMs.compareAndSet(prev, now)) return
        } else {
            lastKeyframeRequestMs.set(now)
        }
        try {
            handle.requestKeyframe()
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        }
    }

    fun sendClipboardSafe(text: String) {
        if (closed.get() || !welcome.supportsClipboard) return
        try {
            handle.sendClipboard(text)
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        }
    }

    fun setQualityProfileSafe(profile: FfiQualityProfile) {
        if (closed.get()) return
        _qualityProfile.value = profile
        try {
            handle.setQualityProfile(profile)
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        }
    }

    fun sendCtrlAltDel() {
        if (closed.get() || !::handle.isInitialized) return
        try {
            handle.sendCtrlAltDel()
        } catch (_: FfiException) {
            // Best-effort: session closed or input channel full.
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        }
    }

    /**
     * Releases media sinks and closes the native QUIC session cleanly. Idempotent.
     */
    fun closeSession() {
        val firstClose: Boolean
        val decoderToRelease: HardwareDecoder?
        val audioToRelease: AudioPlayer?
        val clipToStop: ClipboardSync?
        synchronized(sinkLock) {
            firstClose = closed.compareAndSet(false, true)
            decoderToRelease = decoder
            audioToRelease = audioPlayer
            clipToStop = clipboardSync
            decoder = null
            audioPlayer = null
            clipboardSync = null
        }
        decoderToRelease?.release()
        audioToRelease?.release()
        clipToStop?.stop()
        if (!firstClose) return
        if (::handle.isInitialized) {
            try {
                handle.disconnect()
            } catch (_: IllegalStateException) {
                // Already disconnected or destroyed.
            }
            try {
                handle.close()
            } catch (_: IllegalStateException) {
                // Already destroyed.
            }
        }
    }

    private fun unwrapTimestampUs(rawUInt: UInt): Long {
        val raw = rawUInt.toLong()
        synchronized(ptsLock) {
            if (lastRawPtsUs >= 0L && raw + WRAP_THRESHOLD_US < lastRawPtsUs) {
                ptsEpochUs += UINT32_MODULO_US
            }
            lastRawPtsUs = raw
            return ptsEpochUs + raw
        }
    }

    /**
     * Negotiated video target matching `velox-core` [FfiQualityProfile] presets sent inside the
     * QUIC `Hello` handshake by [VeloxClientHandle.connect].
     */
    data class VideoProfileTarget(
        val maxWidth: Int,
        val maxHeight: Int,
        val maxFps: Int,
    )

    companion object {
        private const val KEYFRAME_REQUEST_COOLDOWN_MS = 500L
        private const val UINT32_MODULO_US = 1L shl 32
        private const val WRAP_THRESHOLD_US = 1L shl 31

        /**
         * Returns the expected negotiation cap (`maxWidth x maxHeight @ maxFps`) for [profile],
         * matching `velox_core::abr::QualityProfile::params()`.
         */
        fun profileTarget(profile: FfiQualityProfile): VideoProfileTarget = when (profile) {
            FfiQualityProfile.AUTO -> VideoProfileTarget(
                maxWidth = 1920,
                maxHeight = 1080,
                maxFps = 60,
            )
            FfiQualityProfile.CELLULAR_LOW -> VideoProfileTarget(
                maxWidth = 1280,
                maxHeight = 720,
                maxFps = 30,
            )
            FfiQualityProfile.BALANCED -> VideoProfileTarget(
                maxWidth = 1920,
                maxHeight = 1080,
                maxFps = 60,
            )
            FfiQualityProfile.LAN_ULTRA -> VideoProfileTarget(
                maxWidth = 2560,
                maxHeight = 1440,
                maxFps = 60,
            )
        }

        /**
         * Connects synchronously to a Velox host. Must be invoked off the main thread (`Dispatchers.IO`).
         */
        @Throws(FfiException::class)
        fun connect(
            host: String,
            port: Int,
            certSha256: String?,
            pairingCode: String?,
            clientName: String,
            preferredCodec: FfiCodec,
            profile: FfiQualityProfile,
        ): ActiveClientSession {
            val hostLabel = if (host.contains(':') && !host.startsWith('[')) {
                "[$host]:$port"
            } else {
                "$host:$port"
            }
            val session = ActiveClientSession(
                hostLabel = hostLabel,
                initialProfile = profile,
            )
            val clientHandle = VeloxClientHandle.connect(
                host = host,
                port = port.coerceIn(1, 65_535).toUShort(),
                certSha256 = certSha256?.trim()?.takeIf { it.isNotEmpty() },
                pairingCode = pairingCode?.trim()?.takeIf { it.isNotEmpty() },
                clientName = clientName.trim().ifEmpty { "Velox Android" },
                preferredCodec = preferredCodec,
                profile = profile,
                callback = session.callback,
            )
            return finalizeConnectedSession(session, clientHandle, profileTarget(profile))
        }

        /**
         * Connects synchronously to a Velox host via P2P UDP signaling + hole-punching,
         * reusing the exact same punched UDP socket for QUIC. Must be invoked off the main
         * thread (`Dispatchers.IO`).
         */
        @Throws(FfiException::class)
        fun connectViaSignaling(
            signalingAddr: String,
            selfId: String,
            targetPeerId: String,
            expectedCertSha256: String?,
            pairingCode: String?,
            clientName: String,
            preferredCodec: FfiCodec,
            profile: FfiQualityProfile,
            maxWidth: Int = profileTarget(profile).maxWidth,
            maxHeight: Int = profileTarget(profile).maxHeight,
            maxFps: Int = profileTarget(profile).maxFps,
        ): ActiveClientSession {
            val cleanTargetId = targetPeerId.trim()
            val cleanSignalingAddr = signalingAddr.trim()
            val session = ActiveClientSession(
                hostLabel = cleanTargetId.ifEmpty { cleanSignalingAddr },
                initialProfile = profile,
            )
            val clientHandle = VeloxClientHandle.connectViaSignaling(
                signalingAddr = cleanSignalingAddr,
                selfId = selfId.trim(),
                targetPeerId = cleanTargetId,
                expectedCertSha256 = expectedCertSha256?.trim()?.takeIf { it.isNotEmpty() },
                pairingCode = pairingCode?.trim()?.takeIf { it.isNotEmpty() },
                clientName = clientName.trim().ifEmpty { "Velox Android" },
                preferredCodec = preferredCodec,
                profile = profile,
                maxWidth = maxWidth.coerceIn(1, 65_535).toUShort(),
                maxHeight = maxHeight.coerceIn(1, 65_535).toUShort(),
                maxFps = maxFps.coerceIn(1, 255).toUByte(),
                callback = session.callback,
            )
            return finalizeConnectedSession(session, clientHandle, profileTarget(profile))
        }

        private fun finalizeConnectedSession(
            session: ActiveClientSession,
            clientHandle: VeloxClientHandle,
            target: VideoProfileTarget,
        ): ActiveClientSession {
            val welcomeInfo = try {
                clientHandle.welcome()
            } catch (e: RuntimeException) {
                session.closed.set(true)
                try {
                    clientHandle.disconnect()
                } catch (_: IllegalStateException) {
                    // Best-effort cleanup.
                }
                try {
                    clientHandle.close()
                } catch (_: IllegalStateException) {
                    // Best-effort cleanup.
                }
                throw e
            }
            session.handle = clientHandle
            session.welcome = welcomeInfo
            session._activeCodec.value = welcomeInfo.selectedCodec
            val w = welcomeInfo.width.toInt().takeIf { it > 0 } ?: target.maxWidth
            val h = welcomeInfo.height.toInt().takeIf { it > 0 } ?: target.maxHeight
            session.updateVideoSize(w, h)
            return session
        }
    }
}
