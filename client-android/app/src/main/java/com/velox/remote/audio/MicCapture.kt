package com.velox.remote.audio

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.os.Process
import androidx.core.content.ContextCompat
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Privacy-first bidirectional microphone capture (`48 kHz`, mono, `PCM_16BIT`).
 *
 * Captures exact `1920`-byte blocks (`960` i16 LE samples = 20 ms) using
 * [MediaRecorder.AudioSource.VOICE_COMMUNICATION] (enabling platform hardware AEC/NS) and delivers
 * each block to [onPcmFrame]. Never starts automatically; callers must explicitly invoke [start]
 * only after user opt-in and runtime `RECORD_AUDIO` permission grant, and [stop] guarantees
 * prompt `AudioRecord` release on pause, disconnect, or session teardown.
 */
class MicCapture(
    private val onPcmFrame: (ByteArray) -> Unit,
    private val onStoppedUnexpectedly: () -> Unit = {},
) {
    private val lock = Any()
    private val running = AtomicBoolean(false)

    private var audioRecord: AudioRecord? = null
    private var captureThread: Thread? = null

    val isRunning: Boolean
        get() = running.get()

    /**
     * Starts microphone capture if `RECORD_AUDIO` permission is granted.
     * Returns `true` when capture is active, `false` if permission is missing or audio init fails.
     */
    fun start(context: Context): Boolean {
        val appCtx = context.applicationContext ?: context
        if (ContextCompat.checkSelfPermission(appCtx, Manifest.permission.RECORD_AUDIO) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            return false
        }

        synchronized(lock) {
            if (running.get()) return true

            val minBuf = AudioRecord.getMinBufferSize(
                SAMPLE_RATE_HZ,
                AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_16BIT,
            )
            if (minBuf <= 0) return false
            val bufferSizeBytes = maxOf(minBuf * 2, FRAME_BYTES * 4)

            val record = try {
                AudioRecord.Builder()
                    .setAudioSource(MediaRecorder.AudioSource.VOICE_COMMUNICATION)
                    .setAudioFormat(
                        AudioFormat.Builder()
                            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                            .setSampleRate(SAMPLE_RATE_HZ)
                            .setChannelMask(AudioFormat.CHANNEL_IN_MONO)
                            .build(),
                    )
                    .setBufferSizeInBytes(bufferSizeBytes)
                    .build()
            } catch (_: SecurityException) {
                null
            } catch (_: UnsupportedOperationException) {
                null
            } catch (_: IllegalArgumentException) {
                null
            } catch (_: IllegalStateException) {
                null
            } ?: return false

            if (record.state != AudioRecord.STATE_INITIALIZED) {
                releaseRecordQuietly(record)
                return false
            }

            try {
                record.startRecording()
            } catch (_: IllegalStateException) {
                releaseRecordQuietly(record)
                return false
            }

            if (record.recordingState != AudioRecord.RECORDSTATE_RECORDING) {
                releaseRecordQuietly(record)
                return false
            }

            running.set(true)
            audioRecord = record

            val worker = Thread(
                { captureLoop(record) },
                "velox-mic-capture",
            ).apply {
                isDaemon = true
            }
            captureThread = worker
            worker.start()
            return true
        }
    }

    /**
     * Stops microphone capture and guarantees underlying [AudioRecord] stop & release.
     * Idempotent and safe from any thread.
     */
    fun stop() {
        running.set(false)
        val recordToStop: AudioRecord?
        val threadToJoin: Thread?
        synchronized(lock) {
            recordToStop = audioRecord
            threadToJoin = captureThread
        }

        if (recordToStop != null) {
            try {
                if (recordToStop.recordingState == AudioRecord.RECORDSTATE_RECORDING) {
                    recordToStop.stop()
                }
            } catch (_: IllegalStateException) {
                // Already stopped or released.
            }
        }

        if (threadToJoin != null && threadToJoin !== Thread.currentThread()) {
            try {
                threadToJoin.join(STOP_JOIN_TIMEOUT_MS)
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
            }
        }

        synchronized(lock) {
            val activeRec = audioRecord
            if (activeRec === recordToStop && (threadToJoin == null || !threadToJoin.isAlive)) {
                audioRecord = null
                captureThread = null
                releaseRecordQuietly(activeRec)
            }
        }
    }

    private fun captureLoop(record: AudioRecord) {
        try {
            Process.setThreadPriority(Process.THREAD_PRIORITY_AUDIO)
        } catch (_: SecurityException) {
            // Non-fatal priority hint.
        } catch (_: IllegalArgumentException) {
            // Non-fatal priority hint.
        }

        var unexpectedFailure = false
        var consecutiveZeroReads = 0
        val frame = ByteArray(FRAME_BYTES)
        try {
            while (running.get()) {
                var filled = 0
                while (filled < FRAME_BYTES && running.get()) {
                    val read = try {
                        record.read(
                            frame,
                            filled,
                            FRAME_BYTES - filled,
                            AudioRecord.READ_BLOCKING,
                        )
                    } catch (_: IllegalStateException) {
                        AudioRecord.ERROR_INVALID_OPERATION
                    }
                    if (read > 0) {
                        consecutiveZeroReads = 0
                        filled += read
                    } else if (read == 0) {
                        if (!running.get()) break
                        consecutiveZeroReads += 1
                        if (consecutiveZeroReads >= MAX_CONSECUTIVE_ZERO_READS) {
                            unexpectedFailure = true
                            break
                        }
                        try {
                            Thread.sleep(ZERO_READ_BACKOFF_MS)
                        } catch (_: InterruptedException) {
                            Thread.currentThread().interrupt()
                            break
                        }
                    } else {
                        if (running.get()) {
                            unexpectedFailure = true
                        }
                        break
                    }
                }
                if (filled == FRAME_BYTES && running.get()) {
                    onPcmFrame(frame)
                } else if (unexpectedFailure) {
                    break
                }
            }
        } finally {
            running.set(false)
            synchronized(lock) {
                if (audioRecord === record) {
                    audioRecord = null
                }
                if (captureThread === Thread.currentThread()) {
                    captureThread = null
                }
            }
            releaseRecordQuietly(record)
            if (unexpectedFailure) {
                onStoppedUnexpectedly()
            }
        }
    }

    private fun releaseRecordQuietly(record: AudioRecord?) {
        if (record == null) return
        try {
            if (record.recordingState == AudioRecord.RECORDSTATE_RECORDING) {
                record.stop()
            }
        } catch (_: IllegalStateException) {
            // Already stopped or uninitialized.
        }
        try {
            record.release()
        } catch (_: IllegalStateException) {
            // Best-effort cleanup.
        }
    }

    companion object {
        const val SAMPLE_RATE_HZ = 48_000
        const val FRAME_SAMPLES = 960
        const val BYTES_PER_SAMPLE = 2
        const val FRAME_BYTES = FRAME_SAMPLES * BYTES_PER_SAMPLE // 1920 bytes = 20ms mono @ 48kHz
        private const val STOP_JOIN_TIMEOUT_MS = 400L
        private const val MAX_CONSECUTIVE_ZERO_READS = 100
        private const val ZERO_READ_BACKOFF_MS = 2L
    }
}
