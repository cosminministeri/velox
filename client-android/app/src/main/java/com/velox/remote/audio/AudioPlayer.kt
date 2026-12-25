package com.velox.remote.audio

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack

/**
 * Low-latency streaming PCM16 audio output using [AudioTrack.PERFORMANCE_MODE_LOW_LATENCY].
 *
 * Uses [AudioTrack.WRITE_NON_BLOCKING] so audio playback never stalls the QUIC receive thread.
 */
class AudioPlayer {
    private val lock = Any()

    private var audioTrack: AudioTrack? = null
    private var configuredSampleRate: Int = 0
    private var configuredChannels: Int = 0
    private var released: Boolean = false

    @Volatile
    private var muted: Boolean = false

    /**
     * Immediately mutes or unmutes local playback, flushing queued audio on mute so silence
     * takes effect without buffered latency.
     */
    fun setMuted(muted: Boolean) {
        this.muted = muted
        synchronized(lock) {
            val track = audioTrack ?: return
            if (released || track.state != AudioTrack.STATE_INITIALIZED) return
            try {
                if (muted) {
                    track.setVolume(0f)
                    if (track.playState == AudioTrack.PLAYSTATE_PLAYING) {
                        track.pause()
                        track.flush()
                    }
                } else {
                    track.setVolume(AudioTrack.getMaxVolume())
                    if (track.playState != AudioTrack.PLAYSTATE_PLAYING) {
                        track.play()
                    }
                }
            } catch (_: IllegalStateException) {
                releaseTrackLocked()
            }
        }
    }

    /**
     * Writes little-endian 16-bit PCM samples in non-blocking mode.
     *
     * Lazily creates or reconfigures the underlying [AudioTrack] if the stream format changes.
     */
    fun writePcm(
        pcmLeBytes: ByteArray,
        sampleRate: Int = DEFAULT_SAMPLE_RATE_HZ,
        channels: Int = DEFAULT_CHANNELS,
    ) {
        if (muted || pcmLeBytes.isEmpty()) return
        val safeRate = sampleRate.takeIf { it in MIN_SAMPLE_RATE_HZ..MAX_SAMPLE_RATE_HZ }
            ?: DEFAULT_SAMPLE_RATE_HZ
        val safeChannels = channels.coerceIn(1, 2)

        synchronized(lock) {
            if (released || muted) return
            val track = ensureTrackLocked(safeRate, safeChannels) ?: return
            try {
                if (track.playState != AudioTrack.PLAYSTATE_PLAYING) {
                    track.play()
                }
                val written = track.write(
                    pcmLeBytes,
                    0,
                    pcmLeBytes.size,
                    AudioTrack.WRITE_NON_BLOCKING,
                )
                if (written == AudioTrack.ERROR_DEAD_OBJECT ||
                    written == AudioTrack.ERROR_INVALID_OPERATION
                ) {
                    releaseTrackLocked()
                }
            } catch (_: IllegalStateException) {
                releaseTrackLocked()
            }
        }
    }

    /**
     * Stops and releases audio hardware resources. Safe to call multiple times.
     */
    fun release() {
        synchronized(lock) {
            if (released) return
            released = true
            releaseTrackLocked()
        }
    }

    private fun ensureTrackLocked(sampleRate: Int, channels: Int): AudioTrack? {
        val current = audioTrack
        if (current != null &&
            current.state == AudioTrack.STATE_INITIALIZED &&
            configuredSampleRate == sampleRate &&
            configuredChannels == channels
        ) {
            return current
        }

        releaseTrackLocked()

        val channelMask = if (channels == 1) {
            AudioFormat.CHANNEL_OUT_MONO
        } else {
            AudioFormat.CHANNEL_OUT_STEREO
        }
        val minBufferSize = AudioTrack.getMinBufferSize(
            sampleRate,
            channelMask,
            AudioFormat.ENCODING_PCM_16BIT,
        )
        if (minBufferSize <= 0) return null

        val bytesPerFrame = channels * BYTES_PER_PCM16_SAMPLE
        val bufferSizeBytes = maxOf(minBufferSize * 2, bytesPerFrame * MIN_FRAME_COUNT)

        val attributes = AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_GAME)
            .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
            .build()

        val format = AudioFormat.Builder()
            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
            .setSampleRate(sampleRate)
            .setChannelMask(channelMask)
            .build()

        val created = try {
            AudioTrack.Builder()
                .setAudioAttributes(attributes)
                .setAudioFormat(format)
                .setBufferSizeInBytes(bufferSizeBytes)
                .setTransferMode(AudioTrack.MODE_STREAM)
                .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
                .build()
        } catch (_: UnsupportedOperationException) {
            null
        } catch (_: IllegalArgumentException) {
            null
        } catch (_: IllegalStateException) {
            null
        } ?: return null

        if (created.state != AudioTrack.STATE_INITIALIZED) {
            try {
                created.release()
            } catch (_: IllegalStateException) {
                // Best-effort cleanup.
            }
            return null
        }

        audioTrack = created
        configuredSampleRate = sampleRate
        configuredChannels = channels
        return created
    }

    private fun releaseTrackLocked() {
        val track = audioTrack
        audioTrack = null
        configuredSampleRate = 0
        configuredChannels = 0
        if (track == null) return

        try {
            if (track.playState == AudioTrack.PLAYSTATE_PLAYING) {
                track.pause()
            }
            track.flush()
            track.stop()
        } catch (_: IllegalStateException) {
            // Track was not initialized or already stopped.
        }
        try {
            track.release()
        } catch (_: IllegalStateException) {
            // Best-effort cleanup.
        }
    }

    companion object {
        const val DEFAULT_SAMPLE_RATE_HZ = 48_000
        const val DEFAULT_CHANNELS = 2
        private const val MIN_SAMPLE_RATE_HZ = 8_000
        private const val MAX_SAMPLE_RATE_HZ = 192_000
        private const val BYTES_PER_PCM16_SAMPLE = 2
        private const val MIN_FRAME_COUNT = 960
    }
}
