package com.velox.remote.bridge

import android.Manifest
import android.app.DownloadManager
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.media.MediaScannerConnection
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.Uri
import android.os.BatteryManager
import android.os.Build
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.DocumentsContract
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import androidx.core.net.toUri
import com.velox.remote.audio.AudioPlayer
import com.velox.remote.audio.MicCapture
import com.velox.remote.ffi.ClientSessionCallback
import com.velox.remote.ffi.ClipboardV2Callback
import com.velox.remote.ffi.CompanionV3Callback
import com.velox.remote.ffi.CursorShapeCallback
import com.velox.remote.ffi.DropV2Callback
import com.velox.remote.ffi.FfiAetherClipboard
import com.velox.remote.ffi.FfiAetherCompanionPacket
import com.velox.remote.ffi.FfiAetherDeviceTelemetry
import com.velox.remote.ffi.FfiAetherDropKind
import com.velox.remote.ffi.FfiAetherDropMessage
import com.velox.remote.ffi.FfiAetherFileTransferControl
import com.velox.remote.ffi.FfiAetherMediaControl
import com.velox.remote.ffi.FfiAetherNetworkKind
import com.velox.remote.ffi.FfiAetherNotificationAction
import com.velox.remote.ffi.FfiAetherNotificationBridge
import com.velox.remote.ffi.FfiAetherPhoneControl
import com.velox.remote.ffi.FfiAetherPhoneData
import com.velox.remote.ffi.FfiAetherPhoneDataKind
import com.velox.remote.ffi.FfiAetherRemoteCaptureMode
import com.velox.remote.ffi.FfiAetherRemoteInputControl
import com.velox.remote.ffi.FfiAetherRemoteInputMode
import com.velox.remote.ffi.FfiAetherRezumeHandoff
import com.velox.remote.ffi.FfiAetherRezumeKind
import com.velox.remote.ffi.FfiChromaMode
import com.velox.remote.ffi.FfiCodec
import com.velox.remote.ffi.FfiCursorShape
import com.velox.remote.ffi.FfiDisplayInfo
import com.velox.remote.ffi.FfiException
import com.velox.remote.ffi.FfiFileTransferStatus
import com.velox.remote.ffi.FfiGamepadRumble
import com.velox.remote.ffi.FfiGamepadState
import com.velox.remote.ffi.FfiHostTelemetry
import com.velox.remote.ffi.FfiLaserPing
import com.velox.remote.ffi.FfiMouseButton
import com.velox.remote.ffi.FfiPlatform
import com.velox.remote.ffi.FfiQualityProfile
import com.velox.remote.ffi.FfiRemoteDirListing
import com.velox.remote.ffi.FfiRemoteMediaAction
import com.velox.remote.ffi.FfiRemotePowerAction
import com.velox.remote.ffi.FfiSessionStats
import com.velox.remote.ffi.FfiUploadEntry
import com.velox.remote.ffi.FfiVideoFrame
import com.velox.remote.ffi.FfiWelcomeInfo
import com.velox.remote.ffi.FileTransferV2Callback
import com.velox.remote.ffi.GamepadRumbleCallback
import com.velox.remote.ffi.HostWolInfoCallback
import com.velox.remote.ffi.LaserPingCallback
import com.velox.remote.ffi.MediaControlV2Callback
import com.velox.remote.ffi.NotificationV2Callback
import com.velox.remote.ffi.PhoneControlV2Callback
import com.velox.remote.ffi.PhoneDataV2Callback
import com.velox.remote.ffi.RemoteInputV2Callback
import com.velox.remote.ffi.RezumeV2Callback
import com.velox.remote.ffi.TelemetryV2Callback
import com.velox.remote.ffi.VeloxClientHandle
import com.velox.remote.ffi.VeloxPunchSocketHandle
import com.velox.remote.ffi.deriveRelayTokenHexFfi
import com.velox.remote.ffi.deriveVeloxId
import com.velox.remote.ffi.isExcludedProjectDirFfi
import com.velox.remote.ffi.validateHttpUrlFfi
import com.velox.remote.host.PendingRemoteCaptureBridge
import com.velox.remote.host.PhoneDataBridge
import com.velox.remote.host.PhoneQuickActionsBridge
import com.velox.remote.host.VeloxNotificationBridgeBus
import com.velox.remote.host.VeloxNotificationListenerService
import com.velox.remote.host.VeloxPhoneLinkService
import com.velox.remote.i18n.tr
import com.velox.remote.i18n.trf
import com.velox.remote.network.PhoneCompanionV3Bridge
import com.velox.remote.network.WebcamForegroundRequest
import com.velox.remote.network.WebcamPermissionRequest
import com.velox.remote.tile.VeloxTileBridge
import java.lang.ref.WeakReference
import com.velox.remote.video.HardwareDecoder
import java.io.File
import java.io.IOException
import java.util.Locale
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

/**
 * Shared storage, SAF sanitization, and MediaStore publication helpers for Ag-Sync transfers
 * across both Client (`ActiveClientSession`) and Phone Host (`VeloxScreenHostService`).
 */
internal object FileSyncStorage {
    private const val VELOX_DIR_NAME = "Velox"
    private const val UPLOAD_STAGE_PREFIX = "upload_stage_"
    private const val STALE_STAGE_MAX_AGE_MS = 60L * 60L * 1_000L
    private const val MAX_SCAN_FILES_IN_DIR = 64
    private const val MAX_SEGMENT_UTF8_BYTES = 200

    private val WINDOWS_RESERVED_NAMES = setOf(
        "CON",
        "PRN",
        "AUX",
        "NUL",
        "COM1",
        "COM2",
        "COM3",
        "COM4",
        "COM5",
        "COM6",
        "COM7",
        "COM8",
        "COM9",
        "LPT1",
        "LPT2",
        "LPT3",
        "LPT4",
        "LPT5",
        "LPT6",
        "LPT7",
        "LPT8",
        "LPT9",
    )

    /**
     * Resolves a guaranteed-writable receive directory for incoming files & projects.
     *
     * Prefers public `Download/Velox` when writable, and cleanly falls back to app-scoped
     * external `Download/Velox` on Scoped Storage devices (Android 10–15) where direct POSIX
     * writes to shared storage are restricted.
     */
    fun resolveReceiveDir(context: Context): File {
        val appCtx = context.applicationContext ?: context
        val publicVelox = resolvePublicDownloadsVeloxDir()
        if (publicVelox != null && isDirectoryWritable(publicVelox)) {
            return publicVelox
        }

        val appDownloads = appCtx.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS)
        if (appDownloads != null) {
            val fallback = File(appDownloads, VELOX_DIR_NAME)
            if (isDirectoryWritable(fallback)) {
                return fallback
            }
        }

        return File(appCtx.filesDir, "VeloxDownloads").apply { mkdirs() }
    }

    /**
     * Exposes newly received files in Android's Files / Downloads / Gallery apps.
     *
     * On API 29+ (Scoped Storage), copies individual received files from app-private storage into
     * `MediaStore.Downloads` under `Download/Velox` so they appear immediately in the system
     * Downloads and Gallery apps. Also invokes [MediaScannerConnection.scanFile].
     */
    fun publishReceivedOutput(context: Context, savedPath: String, filesCount: Int) {
        val appCtx = context.applicationContext ?: context
        val target = File(savedPath)
        if (!target.exists()) return

        if (target.isFile) {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && !isInsidePublicDownloadsVelox(target)) {
                exportFileToMediaStoreDownloads(appCtx, target)
            }
            try {
                MediaScannerConnection.scanFile(
                    appCtx,
                    arrayOf(target.absolutePath),
                    null,
                    null,
                )
            } catch (_: RuntimeException) {
                // Best-effort media indexing.
            }
            return
        }

        if (target.isDirectory && filesCount > 0) {
            val paths = ArrayList<String>(minOf(filesCount, MAX_SCAN_FILES_IN_DIR))
            try {
                target.walkTopDown()
                    .filter { it.isFile }
                    .take(MAX_SCAN_FILES_IN_DIR)
                    .forEach { paths.add(it.absolutePath) }
                if (paths.isNotEmpty()) {
                    MediaScannerConnection.scanFile(
                        appCtx,
                        paths.toTypedArray(),
                        null,
                        null,
                    )
                }
            } catch (_: RuntimeException) {
                // Best-effort media scan.
            }
        }
    }

    /**
     * Opens a received file (via `FileProvider`) or the system Downloads viewer safely.
     */
    fun openReceivedLocation(context: Context, savedPath: String?): Boolean {
        val appCtx = context.applicationContext ?: context
        if (!savedPath.isNullOrBlank()) {
            val target = File(savedPath)
            if (target.isFile) {
                val opened = try {
                    val uri = FileProvider.getUriForFile(
                        appCtx,
                        "${appCtx.packageName}.fileprovider",
                        target,
                    )
                    val mime = guessMimeType(target.name)
                    val viewIntent = Intent(Intent.ACTION_VIEW).apply {
                        setDataAndType(uri, mime)
                        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                        addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    }
                    context.startActivity(viewIntent)
                    true
                } catch (_: ActivityNotFoundException) {
                    false
                } catch (_: IllegalArgumentException) {
                    false
                } catch (_: SecurityException) {
                    false
                }
                if (opened) return true
            }
        }

        return try {
            val downloadsIntent = Intent(DownloadManager.ACTION_VIEW_DOWNLOADS).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            context.startActivity(downloadsIntent)
            true
        } catch (_: ActivityNotFoundException) {
            false
        } catch (_: SecurityException) {
            false
        }
    }

    fun cleanupStaleUploadStages(cacheDir: File) {
        val cutoff = System.currentTimeMillis() - STALE_STAGE_MAX_AGE_MS
        val stale = cacheDir.listFiles { file ->
            file.isDirectory &&
                file.name.startsWith(UPLOAD_STAGE_PREFIX) &&
                file.lastModified() < cutoff
        } ?: return
        for (dir in stale) {
            dir.deleteRecursively()
        }
    }

    fun createUploadStageDir(cacheDir: File): File =
        File(cacheDir, "${UPLOAD_STAGE_PREFIX}${System.nanoTime()}").apply { mkdirs() }

    /**
     * Sanitizes a single path segment so it always satisfies `velox_core::file_sync::validate_single_name`.
     */
    fun sanitizeSegmentName(raw: String?, fallback: String): String {
        val cleaned = buildString {
            raw.orEmpty().forEach { ch ->
                val forbidden = ch.code <= 0x1F ||
                    ch.code == 0x7F ||
                    ch == '/' ||
                    ch == '\\' ||
                    ch == ':' ||
                    ch == '*' ||
                    ch == '?' ||
                    ch == '"' ||
                    ch == '<' ||
                    ch == '>' ||
                    ch == '|'
                if (!forbidden) {
                    append(ch)
                } else {
                    append('_')
                }
            }
        }.trim().trimEnd('.', ' ')

        if (cleaned.isEmpty() || cleaned == "." || cleaned == "..") {
            return fallback
        }

        val trimmedBytes = truncateUtf8(cleaned, MAX_SEGMENT_UTF8_BYTES).trimEnd('.', ' ')
        if (trimmedBytes.isEmpty() || trimmedBytes == "." || trimmedBytes == "..") {
            return fallback
        }

        val baseUpper = trimmedBytes.substringBefore('.').uppercase(Locale.ROOT)
        return if (baseUpper in WINDOWS_RESERVED_NAMES) {
            "_$trimmedBytes"
        } else {
            trimmedBytes
        }
    }

    fun disambiguateRelPath(relPath: String, usedLower: MutableSet<String>): String {
        val initialKey = relPath.lowercase(Locale.ROOT)
        if (usedLower.add(initialKey)) return relPath

        val slashIdx = relPath.lastIndexOf('/')
        val dirPrefix = if (slashIdx >= 0) relPath.substring(0, slashIdx + 1) else ""
        val leaf = if (slashIdx >= 0) relPath.substring(slashIdx + 1) else relPath
        val dotIdx = leaf.lastIndexOf('.')
        val stem = if (dotIdx > 0) leaf.substring(0, dotIdx) else leaf
        val ext = if (dotIdx > 0) leaf.substring(dotIdx) else ""

        for (index in 2..9_999) {
            val candidateLeaf = sanitizeSegmentName("$stem ($index)$ext", "file_$index$ext")
            val candidate = "$dirPrefix$candidateLeaf"
            if (usedLower.add(candidate.lowercase(Locale.ROOT))) {
                return candidate
            }
        }
        val fallback = "${dirPrefix}file_${System.nanoTime()}$ext"
        usedLower.add(fallback.lowercase(Locale.ROOT))
        return fallback
    }

    @Suppress("DEPRECATION")
    private fun resolvePublicDownloadsVeloxDir(): File? {
        val publicDownloads = try {
            Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS)
        } catch (_: RuntimeException) {
            null
        } ?: return null
        return File(publicDownloads, VELOX_DIR_NAME)
    }

    private fun isInsidePublicDownloadsVelox(file: File): Boolean {
        val publicDir = resolvePublicDownloadsVeloxDir() ?: return false
        return try {
            val publicPath = publicDir.canonicalPath
            val filePath = file.canonicalPath
            filePath == publicPath || filePath.startsWith(publicPath + File.separator)
        } catch (_: IOException) {
            false
        }
    }

    private fun isDirectoryWritable(dir: File): Boolean = try {
        if (!dir.exists() && !dir.mkdirs()) {
            false
        } else if (!dir.isDirectory) {
            false
        } else {
            val probe = File(dir, ".velox_probe_${System.nanoTime()}")
            probe.outputStream().use { it.write(0) }
            probe.delete()
            true
        }
    } catch (_: SecurityException) {
        false
    } catch (_: IOException) {
        false
    }

    private fun exportFileToMediaStoreDownloads(context: Context, sourceFile: File) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return
        val resolver = context.contentResolver
        val values = ContentValues().apply {
            put(MediaStore.MediaColumns.DISPLAY_NAME, sourceFile.name)
            put(MediaStore.MediaColumns.MIME_TYPE, guessMimeType(sourceFile.name))
            put(
                MediaStore.MediaColumns.RELATIVE_PATH,
                "${Environment.DIRECTORY_DOWNLOADS}/$VELOX_DIR_NAME",
            )
            put(MediaStore.MediaColumns.IS_PENDING, 1)
        }
        val insertedUri = try {
            resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
        } catch (_: SecurityException) {
            null
        } catch (_: IllegalArgumentException) {
            null
        } ?: return

        try {
            val out = resolver.openOutputStream(insertedUri)
            if (out == null) {
                resolver.delete(insertedUri, null, null)
                return
            }
            out.use { output ->
                sourceFile.inputStream().use { input ->
                    input.copyTo(output, bufferSize = 64 * 1024)
                }
            }
            val doneValues = ContentValues().apply {
                put(MediaStore.MediaColumns.IS_PENDING, 0)
            }
            resolver.update(insertedUri, doneValues, null, null)
        } catch (_: IOException) {
            try {
                resolver.delete(insertedUri, null, null)
            } catch (_: RuntimeException) {
                // Best-effort cleanup.
            }
        } catch (_: SecurityException) {
            try {
                resolver.delete(insertedUri, null, null)
            } catch (_: RuntimeException) {
                // Best-effort cleanup.
            }
        }
    }

    private fun guessMimeType(fileName: String): String {
        val ext = fileName.substringAfterLast('.', "").lowercase(Locale.ROOT)
        if (ext.isEmpty()) return "application/octet-stream"
        return MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext)
            ?: "application/octet-stream"
    }

    private fun truncateUtf8(text: String, maxBytes: Int): String {
        if (text.toByteArray(Charsets.UTF_8).size <= maxBytes) return text
        val sb = StringBuilder()
        var bytes = 0
        for (ch in text) {
            val charBytes = ch.toString().toByteArray(Charsets.UTF_8).size
            if (bytes + charBytes > maxBytes) break
            sb.append(ch)
            bytes += charBytes
        }
        return sb.toString()
    }
}

/**
 * Active transient laser pointer ping rendered on the stream canvas.
 * [createdAtMs] uses monotonic [SystemClock.elapsedRealtime].
 */
data class ActiveLaserPing(
    val id: Long,
    val xNorm: Int,
    val yNorm: Int,
    val colorIdx: Int,
    val createdAtMs: Long,
)

/**
 * Live host PC media playback & master volume snapshot synchronized over `MediaControlV2`.
 */
data class HostMediaState(
    val volumePercent: Int = 50,
    val muted: Boolean = false,
    val isPlaying: Boolean = false,
    val title: String = "",
    val artist: String = "",
    val hasLiveSync: Boolean = false,
)

/**
 * Category for unified cross-device timeline entries shown in the Activity feed.
 */
enum class AetherActivityCategory {
    CLIPBOARD,
    DROP,
    FILE,
}

/**
 * Unified chronological entry merging Clipboard history, Drop messages, and File transfers.
 */
data class AetherActivityItem(
    val id: String,
    val category: AetherActivityCategory,
    val title: String,
    val body: String,
    val sourceDevice: String,
    val timestampMs: Long,
    val fromRemote: Boolean,
    val urlOrNull: String? = null,
    val dropKind: FfiAetherDropKind? = null,
)

/**
 * In-memory, bounded store backing both the Drop chat and unified Activity timeline across
 * active sessions and Home (`0%` idle CPU overhead via `SharingStarted.WhileSubscribed(0)`).
 */
object AetherActivityStore {
    const val MAX_DROP_MESSAGES = 100
    private const val MAX_FILE_EVENTS = 50

    private val lock = Any()
    private val storeScope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private val fileEventSeq = AtomicLong(1L)

    private val _dropMessages = MutableStateFlow<List<FfiAetherDropMessage>>(emptyList())
    val dropMessages: StateFlow<List<FfiAetherDropMessage>> = _dropMessages.asStateFlow()

    private val _localDropMessageIds = MutableStateFlow<Set<String>>(emptySet())
    val localDropMessageIds: StateFlow<Set<String>> = _localDropMessageIds.asStateFlow()

    private val _fileEvents = MutableStateFlow<List<AetherActivityItem>>(emptyList())

    val activityItems: StateFlow<List<AetherActivityItem>> = combine(
        ClipboardHistoryStore.items,
        _dropMessages,
        _localDropMessageIds,
        _fileEvents,
    ) { clipItems, drops, localIds, files ->
        val merged = ArrayList<AetherActivityItem>(clipItems.size + drops.size + files.size)
        for (clip in clipItems) {
            val trimmed = clip.text.trim()
            val url = if (trimmed.startsWith("http://", ignoreCase = true) ||
                trimmed.startsWith("https://", ignoreCase = true)
            ) {
                try {
                    validateHttpUrlFfi(trimmed)
                } catch (_: LinkageError) {
                    null
                } catch (_: RuntimeException) {
                    null
                }
            } else {
                null
            }
            merged.add(
                AetherActivityItem(
                    id = "clip_${clip.id}",
                    category = AetherActivityCategory.CLIPBOARD,
                    title = clip.preview,
                    body = clip.text,
                    sourceDevice = clip.sourceDevice.orEmpty(),
                    timestampMs = clip.timestampMs,
                    fromRemote = clip.fromRemote,
                    urlOrNull = url,
                ),
            )
        }
        for (msg in drops) {
            val isLocal = msg.messageId in localIds
            val tsMs = msg.timestampUnix.toLong().coerceAtLeast(0L) * 1_000L
            val title = when (msg.kind) {
                FfiAetherDropKind.FILE_NOTICE,
                FfiAetherDropKind.IMAGE_NOTICE,
                -> msg.fileName?.takeIf { it.isNotBlank() } ?: msg.text
                else -> msg.text
            }
            val url = if (msg.kind == FfiAetherDropKind.LINK) msg.text else null
            merged.add(
                AetherActivityItem(
                    id = "drop_${msg.messageId}",
                    category = AetherActivityCategory.DROP,
                    title = title,
                    body = msg.text,
                    sourceDevice = msg.senderDevice,
                    timestampMs = tsMs,
                    fromRemote = !isLocal,
                    urlOrNull = url,
                    dropKind = msg.kind,
                ),
            )
        }
        merged.addAll(files)
        merged.sortByDescending { it.timestampMs }
        merged
    }.stateIn(
        scope = storeScope,
        started = SharingStarted.WhileSubscribed(stopTimeoutMillis = 0L),
        initialValue = emptyList(),
    )

    fun recordDropMessage(message: FfiAetherDropMessage, isLocal: Boolean) {
        synchronized(lock) {
            val current = _dropMessages.value
            if (current.any { it.messageId == message.messageId }) return
            val updated = (current + message).let { list ->
                if (list.size > MAX_DROP_MESSAGES) {
                    list.takeLast(MAX_DROP_MESSAGES)
                } else {
                    list
                }
            }
            _dropMessages.value = updated
            if (isLocal) {
                val keptIds = updated.mapTo(HashSet(updated.size)) { it.messageId }
                _localDropMessageIds.value =
                    (_localDropMessageIds.value + message.messageId).intersect(keptIds)
            }
        }
    }

    fun recordFileEvent(
        fileName: String,
        detail: String,
        sourceDevice: String,
        fromRemote: Boolean,
    ) {
        val cleanName = fileName.trim().ifEmpty { return }
        val nowMs = System.currentTimeMillis()
        val item = AetherActivityItem(
            id = "file_${fileEventSeq.incrementAndGet()}",
            category = AetherActivityCategory.FILE,
            title = cleanName,
            body = detail.trim().ifEmpty { cleanName },
            sourceDevice = sourceDevice.trim(),
            timestampMs = nowMs,
            fromRemote = fromRemote,
        )
        synchronized(lock) {
            val updated = (listOf(item) + _fileEvents.value).take(MAX_FILE_EVENTS)
            _fileEvents.value = updated
        }
    }
}

/**
 * Live Aether v2 device health & network telemetry received from the remote host (`TelemetryV2`).
 */
data class HostTelemetryState(
    val batteryPct: Int? = null,
    val charging: Boolean = false,
    val rttMs: Int? = null,
    val networkKind: FfiAetherNetworkKind = FfiAetherNetworkKind.UNKNOWN,
    val cpuPct: Int? = null,
    val gpuPct: Int? = null,
    val wolCapable: Boolean = false,
)

/**
 * Thread-safe bridge between the UniFFI [VeloxClientHandle] / [ClientSessionCallback] and
 * Android UI / media sinks ([HardwareDecoder], [AudioPlayer], [ClipboardSync]) plus Ag-Sync
 * bidirectional file/project transfer and remote PC browsing.
 *
 * Ensures zero race conditions between handshake completion and `TextureView` creation,
 * and guarantees idempotent resource release on disconnect or Activity disposal.
 */
class ActiveClientSession private constructor(
    val hostLabel: String,
    initialProfile: FfiQualityProfile,
    private val isRelayedSession: Boolean = false,
    private val expectedPeerCertSha256: String? = null,
) {
    internal val sessionId: Long = nextSessionId.incrementAndGet()
    private val closed = AtomicBoolean(false)
    private val intentionalDisconnect = AtomicBoolean(false)
    private val lastKeyframeRequestMs = AtomicLong(0L)
    private val lastDisplaySwitchMs = AtomicLong(0L)
    private val transferOpActive = AtomicBoolean(false)
    private val stagingCancelled = AtomicBoolean(false)
    private val listDirRequestSeq = AtomicLong(0L)
    private val laserPingIdGen = AtomicLong(1L)
    private val rezumeSeq = AtomicLong(0L)
    private val dropSeq = AtomicLong(0L)
    private val connectedAtElapsedMs: Long = SystemClock.elapsedRealtime()
    @Volatile
    private var hostSupportsAetherV2: Boolean = false
    @Volatile
    private var notificationBridgeSink: VeloxNotificationBridgeBus.BridgeSink? = null
    @Volatile
    private var phoneQuickActionsBridge: PhoneQuickActionsBridge? = null
    @Volatile
    private var phoneDataBridge: PhoneDataBridge? = null
    @Volatile
    private var phoneCompanionV3Bridge: PhoneCompanionV3Bridge? = null
    @Volatile
    private var pendingHostWolMac: String? = null
    private val initialPhoneStateSent = AtomicBoolean(false)
    private val initialPhoneLinkAutoSyncStarted = AtomicBoolean(false)
    private val phoneLinkSyncInFlight = AtomicBoolean(false)
    private val phoneLinkSyncAgain = AtomicBoolean(false)
    private val sinkLock = Any()
    private val micLock = Any()
    private val ptsLock = Any()
    private val muteLock = Any()
    private val hostVolumeLock = Any()
    private val stageLock = Any()
    private val laserPingLock = Any()
    private val veloxDriveUploadLock = Any()
    private val pendingVeloxDriveUploads = LinkedHashMap<String, FfiUploadEntry>()
    private var veloxDriveUploadRunning: Boolean = false
    private val sessionScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val controlMutex = Mutex()
    private val phoneControlMutex = Mutex()
    private val phoneDataMutex = Mutex()
    private var ptsEpochUs: Long = 0L
    private var lastRawPtsUs: Long = -1L
    private var pendingHostVolume: Pair<Int, Boolean>? = null
    private var volumeSendRunning: Boolean = false
    private var pendingMediaV2Volume: Pair<Int?, Boolean?>? = null
    private var mediaV2VolumeSendRunning: Boolean = false
    private var audioMutedBeforeVideoLess: Boolean? = null
    @Volatile
    private var localVolumeGraceUntilMs: Long = 0L
    private var laserPingPruneJob: Job? = null

    @Volatile
    private var appContext: Context? = null

    @Volatile
    private var receiveDir: File? = null

    @Volatile
    private var activeStageDir: File? = null

    @Volatile
    private var decoder: HardwareDecoder? = null

    @Volatile
    private var audioPlayer: AudioPlayer? = null

    @Volatile
    private var clipboardSync: ClipboardSync? = null

    @Volatile
    private var micCapture: MicCapture? = null

    @Volatile
    private var gamepadRumbleCallback: GamepadRumbleCallback? = null

    @Volatile
    private var listDirJob: Job? = null

    @Volatile
    private var inboundPollJob: Job? = null

    @Volatile
    private var noticeDismissJob: Job? = null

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

    private val _displays = MutableStateFlow<List<FfiDisplayInfo>>(emptyList())
    val displays: StateFlow<List<FfiDisplayInfo>> = _displays.asStateFlow()

    private val _activeDisplayIndex = MutableStateFlow(0)
    val activeDisplayIndex: StateFlow<Int> = _activeDisplayIndex.asStateFlow()

    private val _hostTelemetry = MutableStateFlow<FfiHostTelemetry?>(null)
    val hostTelemetry: StateFlow<FfiHostTelemetry?> = _hostTelemetry.asStateFlow()

    private val _hostDeviceTelemetry = MutableStateFlow<HostTelemetryState?>(null)
    val hostDeviceTelemetry: StateFlow<HostTelemetryState?> = _hostDeviceTelemetry.asStateFlow()

    private val _remoteInputMode = MutableStateFlow(FfiAetherRemoteInputMode.FULL_STREAM)
    val remoteInputMode: StateFlow<FfiAetherRemoteInputMode> = _remoteInputMode.asStateFlow()

    private val _pcRequestedGamepadMode = MutableStateFlow<Boolean?>(null)
    val pcRequestedGamepadMode: StateFlow<Boolean?> = _pcRequestedGamepadMode.asStateFlow()

    private val _currentRttMs = MutableStateFlow(0)
    val currentRttMs: StateFlow<Int> = _currentRttMs.asStateFlow()

    private val _audioMuted = MutableStateFlow(false)
    val audioMuted: StateFlow<Boolean> = _audioMuted.asStateFlow()

    private val _privacyModeEnabled = MutableStateFlow(false)
    val privacyModeEnabled: StateFlow<Boolean> = _privacyModeEnabled.asStateFlow()

    private val _chromaMode = MutableStateFlow(FfiChromaMode.STANDARD420)
    val chromaMode: StateFlow<FfiChromaMode> = _chromaMode.asStateFlow()

    private val _micEnabled = MutableStateFlow(false)
    val micEnabled: StateFlow<Boolean> = _micEnabled.asStateFlow()

    private val _hostVolumePercent = MutableStateFlow(50)
    val hostVolumePercent: StateFlow<Int> = _hostVolumePercent.asStateFlow()

    private val _hostVolumeMuted = MutableStateFlow(false)
    val hostVolumeMuted: StateFlow<Boolean> = _hostVolumeMuted.asStateFlow()

    private val _hostMediaState = MutableStateFlow(HostMediaState())
    val hostMediaState: StateFlow<HostMediaState> = _hostMediaState.asStateFlow()

    private val _latestFileTransferV2 = MutableStateFlow<FfiAetherFileTransferControl?>(null)
    val latestFileTransferV2: StateFlow<FfiAetherFileTransferControl?> =
        _latestFileTransferV2.asStateFlow()

    private val _incomingRezume = MutableStateFlow<FfiAetherRezumeHandoff?>(null)
    val incomingRezume: StateFlow<FfiAetherRezumeHandoff?> = _incomingRezume.asStateFlow()

    val dropMessages: StateFlow<List<FfiAetherDropMessage>> = AetherActivityStore.dropMessages

    val activityItems: StateFlow<List<AetherActivityItem>> = AetherActivityStore.activityItems

    private val _decodeMs = MutableStateFlow(0f)
    val decodeMs: StateFlow<Float> = _decodeMs.asStateFlow()

    private val _fileTransferStatus = MutableStateFlow(idleTransferStatus())
    val fileTransferStatus: StateFlow<FfiFileTransferStatus> = _fileTransferStatus.asStateFlow()

    private val _remoteDirListing = MutableStateFlow<FfiRemoteDirListing?>(null)
    val remoteDirListing: StateFlow<FfiRemoteDirListing?> = _remoteDirListing.asStateFlow()

    private val _remoteDirLoading = MutableStateFlow(false)
    val remoteDirLoading: StateFlow<Boolean> = _remoteDirLoading.asStateFlow()

    private val _transferNotice = MutableStateFlow<String?>(null)
    val transferNotice: StateFlow<String?> = _transferNotice.asStateFlow()

    private val _cursorShape = MutableStateFlow<FfiCursorShape?>(null)
    val cursorShape: StateFlow<FfiCursorShape?> = _cursorShape.asStateFlow()

    private val _laserPings = MutableStateFlow<List<ActiveLaserPing>>(emptyList())
    val laserPings: StateFlow<List<ActiveLaserPing>> = _laserPings.asStateFlow()

    private val _lastDisconnectWasNetworkDrop = MutableStateFlow(false)
    val lastDisconnectWasNetworkDrop: StateFlow<Boolean> = _lastDisconnectWasNetworkDrop.asStateFlow()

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
            if (closed.get() || _audioMuted.value) return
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

        override fun onClipboardImage(width: UInt, height: UInt, pngBytes: ByteArray) {
            if (closed.get()) return
            clipboardSync?.applyRemoteClipboardImage(
                width = width.toInt(),
                height = height.toInt(),
                pngBytes = pngBytes,
            )
            postTransferNotice(tr("Immagine copiata negli appunti"))
        }

        override fun onFileReceived(rootName: String, savedPath: String, filesCount: UInt) {
            if (closed.get()) return
            val isVeloxDriveSync = rootName == PhoneCompanionV3Bridge.VELOX_DRIVE_DIR_NAME ||
                rootName.startsWith(PhoneCompanionV3Bridge.VELOX_DRIVE_SYNC_PREFIX)
            if (isVeloxDriveSync) {
                val ctx = appContext ?: defaultAppContext
                if (savedPath.isNotBlank()) {
                    sessionScope.launch(Dispatchers.IO) {
                        val stagedDir = File(savedPath)
                        if (ctx == null || !VeloxPrefs.isVeloxDriveEnabled(ctx)) {
                            PhoneCompanionV3Bridge.deleteStagedTreeSafe(stagedDir)
                        } else {
                            PhoneCompanionV3Bridge.commitIncomingVeloxDriveBundle(ctx, stagedDir)
                        }
                    }
                }
                return
            }

            val count = filesCount.toInt().coerceAtLeast(1)
            val label = rootName.ifBlank { tr("file") }
            val countLabel = if (count == 1) tr("1 file") else trf("%d file", count)
            postTransferNotice(trf("Ricevuto %s (%s)", label, countLabel))
            AetherActivityStore.recordFileEvent(
                fileName = label,
                detail = trf("File ricevuto: %s", "$label ($countLabel)"),
                sourceDevice = hostLabel,
                fromRemote = true,
            )
            refreshTransferStatusSnapshot()
            val ctx = appContext
            if (ctx != null && savedPath.isNotBlank()) {
                sessionScope.launch {
                    FileSyncStorage.publishReceivedOutput(ctx, savedPath, count)
                }
            }
        }

        override fun onStats(stats: FfiSessionStats) {
            if (closed.get()) return
            _stats.value = stats
        }

        override fun onDisconnected(reason: String) {
            val cleaned = reason.trim().ifEmpty { tr("Connessione chiusa dall'host") }
            val wasNetworkDrop = !intentionalDisconnect.get() &&
                !closed.get() &&
                !isExplicitOrAuthDisconnectReason(reason) &&
                !isExplicitOrAuthDisconnectReason(cleaned)
            _lastDisconnectWasNetworkDrop.value = wasNetworkDrop
            _cursorShape.value = null
            synchronized(hostVolumeLock) {
                pendingHostVolume = null
                pendingMediaV2Volume = null
                localVolumeGraceUntilMs = 0L
                _hostMediaState.value = HostMediaState()
                _hostVolumePercent.value = 50
                _hostVolumeMuted.value = false
            }
            _latestFileTransferV2.value = null
            _incomingRezume.value = null
            _hostDeviceTelemetry.value = null
            _currentRttMs.value = 0
            detachNotificationBridge()
            synchronized(muteLock) {
                audioMutedBeforeVideoLess = null
                if (!wasNetworkDrop) {
                    _remoteInputMode.value = FfiAetherRemoteInputMode.FULL_STREAM
                }
            }
            synchronized(laserPingLock) {
                _laserPings.value = emptyList()
                laserPingPruneJob?.cancel()
                laserPingPruneJob = null
            }
            _disconnectReason.value = cleaned
            stopMicCapture()
            silenceAndDetachRumbleCallback()
            clearSessionRuntimeState()
        }
    }

    private sealed class CopyOutcome {
        data class Ok(val bytes: Long) : CopyOutcome()
        data object Cancelled : CopyOutcome()
        data class Error(val detail: String) : CopyOutcome()
    }

    /**
     * Binds Android application context to configure the Ag-Sync receive folder if not already
     * set synchronously during connection, and cleans stale upload staging caches. Idempotent.
     */
    fun initializeContext(context: Context) {
        val appCtx = context.applicationContext ?: context
        appContext = appCtx
        defaultAppContext = appCtx
        if (closed.get()) return
        currentSessionRef = WeakReference(this)
        syncNotificationBridgeRegistration()
        ensurePhoneQuickActionsBridge(appCtx)
        ensurePhoneDataBridge(appCtx)
        ensurePhoneCompanionV3Bridge(appCtx)
        sendInitialPhoneStateIfReady()
        if (initialPhoneLinkAutoSyncStarted.compareAndSet(false, true)) {
            triggerImmediatePhoneLinkSync()
        }
        pendingHostWolMac?.let { pendingMac ->
            persistLearnedHostWolInfo(pendingMac, null)
        }
        sessionScope.launch {
            FileSyncStorage.cleanupStaleUploadStages(appCtx.cacheDir)
            val alreadyConfigured = receiveDir?.isDirectory == true
            val dir = ensureReceiveDirLocked(appCtx)
            if (!alreadyConfigured && !closed.get() && ::handle.isInitialized) {
                try {
                    handle.setFileReceiveDir(dir.absolutePath)
                } catch (_: IllegalStateException) {
                    // Handle already destroyed.
                }
            }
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
                player?.setMuted(_audioMuted.value)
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

    fun detachClipboardSync(expected: ClipboardSync? = null) {
        val toStop: ClipboardSync? = synchronized(sinkLock) {
            val current = clipboardSync
            if (current == null || (expected != null && current !== expected)) {
                null
            } else {
                clipboardSync = null
                current
            }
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

    fun localDeviceName(): String {
        val ctx = appContext ?: defaultAppContext
        if (ctx != null) {
            val saved = VeloxPrefs.getDeviceName(ctx).trim()
            if (saved.isNotEmpty()) return saved
        }
        val model = Build.MODEL.orEmpty().trim()
        return if (model.isNotEmpty()) model else "Android"
    }

    private fun dispatchClipboardV2Async(text: String) {
        if (closed.get() || !::handle.isInitialized || !::welcome.isInitialized || !welcome.supportsClipboard) {
            return
        }
        if (text.isBlank() ||
            text.indexOf('\u0000') >= 0 ||
            text.length > MAX_CLIPBOARD_V2_UTF8_BYTES
        ) {
            return
        }
        if (text.toByteArray(Charsets.UTF_8).size > MAX_CLIPBOARD_V2_UTF8_BYTES) {
            return
        }
        val source = localDeviceName()
        sessionScope.launch {
            if (closed.get() || !::handle.isInitialized) return@launch
            try {
                handle.sendClipboardV2Text(text, source)
            } catch (_: FfiException) {
                // Best-effort alongside legacy clipboard.
            } catch (_: IllegalStateException) {
                // Handle already destroyed.
            } catch (_: LinkageError) {
                // Native library mismatch.
            }
        }
    }

    fun sendClipboardSafe(text: String) {
        if (closed.get() || !::handle.isInitialized || !::welcome.isInitialized || !welcome.supportsClipboard) {
            return
        }
        try {
            handle.sendClipboard(text)
            dispatchClipboardV2Async(text)
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        }
    }

    /**
     * Sends an explicit clipboard text clip (e.g. tapped from [ClipboardHistoryStore]) to the
     * remote peer and shows a brief confirmation notice.
     */
    fun sendClipboardTextWithNotice(
        text: String,
        notice: String = tr("Appunto inviato al PC"),
    ): Boolean {
        if (closed.get() || !::handle.isInitialized || !::welcome.isInitialized || !welcome.supportsClipboard) {
            postTransferNotice(tr("Appunti non supportati dall'host"))
            return false
        }
        if (text.isEmpty() || text.indexOf('\u0000') >= 0) return false
        return try {
            handle.sendClipboard(text)
            dispatchClipboardV2Async(text)
            ClipboardHistoryStore.record(
                text = text,
                fromRemote = false,
                sourceDevice = localDeviceName(),
            )
            postTransferNotice(notice)
            true
        } catch (_: IllegalStateException) {
            false
        }
    }

    fun sendClipboardImageSafe(width: Int, height: Int, pngBytes: ByteArray) {
        if (closed.get() || !::welcome.isInitialized || !welcome.supportsClipboard) return
        if (width <= 0 || height <= 0 || pngBytes.isEmpty()) return
        sessionScope.launch {
            if (closed.get() || !::handle.isInitialized) return@launch
            try {
                handle.sendClipboardImage(width.toUInt(), height.toUInt(), pngBytes)
            } catch (_: FfiException) {
                // Best-effort clipboard image upload.
            } catch (_: IllegalStateException) {
                // Handle already destroyed.
            }
        }
    }

    /**
     * Triggers Android 10–15 focus-regained clipboard synchronization.
     */
    fun syncClipboardOnFocus() {
        if (closed.get()) return
        clipboardSync?.syncOnWindowFocus()
    }

    /**
     * Immediately pushes Android's current clipboard (text or image) to the remote PC.
     *
     * Falls back to a direct, sensitivity-aware [ClipboardManager] text read when called from a
     * Quick Settings Tile launch while the streaming Activity's [ClipboardSync] is detached.
     */
    fun sendClipboardNow(context: Context? = null): Boolean {
        if (closed.get() || !::handle.isInitialized || !::welcome.isInitialized || !welcome.supportsClipboard) {
            postTransferNotice(tr("Appunti non supportati dall'host"))
            return false
        }
        val activeSync = synchronized(sinkLock) { clipboardSync }
        val sent = if (activeSync != null) {
            activeSync.forceSendLocalClipboard()
        } else {
            sendClipboardDirectlyFromManager(context ?: appContext)
        }
        postTransferNotice(if (sent) tr("Appunti inviati al PC") else tr("Appunti vuoti"))
        return sent
    }

    private fun sendClipboardDirectlyFromManager(context: Context?): Boolean {
        val appCtx = context?.applicationContext ?: context ?: return false
        val manager = appCtx.getSystemService(ClipboardManager::class.java) ?: return false
        val clip = try {
            manager.primaryClip
        } catch (_: SecurityException) {
            return false
        } catch (_: IllegalStateException) {
            return false
        } ?: return false
        if (clip.itemCount <= 0 || isSensitiveClip(clip)) return false
        val item = clip.getItemAt(0) ?: return false
        val directText = item.text?.toString()
        val rawText = when {
            !directText.isNullOrEmpty() -> directText
            item.uri != null -> return false
            else -> try {
                item.coerceToText(appCtx)?.toString()
            } catch (_: RuntimeException) {
                null
            }
        } ?: return false
        if (rawText.isEmpty() ||
            rawText.length > MAX_DIRECT_CLIPBOARD_CHARS ||
            rawText.indexOf('\u0000') >= 0
        ) {
            return false
        }
        if (rawText.toByteArray(Charsets.UTF_8).size > MAX_DIRECT_CLIPBOARD_UTF8_BYTES) {
            return false
        }
        return try {
            handle.sendClipboard(rawText)
            dispatchClipboardV2Async(rawText)
            ClipboardHistoryStore.record(
                text = rawText,
                fromRemote = false,
                sourceDevice = localDeviceName(),
            )
            true
        } catch (_: IllegalStateException) {
            false
        }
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

    fun showNotice(message: String) {
        postTransferNotice(message)
    }

    fun dismissTransferNotice() {
        noticeDismissJob?.cancel()
        noticeDismissJob = null
        _transferNotice.value = null
    }

    fun dismissTransferStatus() {
        if (!_fileTransferStatus.value.active) {
            _fileTransferStatus.value = idleTransferStatus()
        }
    }

    /**
     * Stages one or more SAF document URIs into a temporary cache directory on `Dispatchers.IO`,
     * streams them via `sendStagedEntries`, tracks progress every 200ms, and cleans up staging.
     */
    fun sendFilesFromUris(
        uris: List<Uri>,
        smartExclude: Boolean = true,
        onStagingFinished: (() -> Unit)? = null,
    ) {
        if (closed.get() || uris.isEmpty() || !::handle.isInitialized) {
            onStagingFinished?.invoke()
            return
        }
        val ctx = appContext ?: run {
            onStagingFinished?.invoke()
            return
        }
        if (!transferOpActive.compareAndSet(false, true)) {
            postTransferNotice(tr("Trasferimento già in corso"))
            onStagingFinished?.invoke()
            return
        }
        stagingCancelled.set(false)

        sessionScope.launch {
            var stageDir: File? = null
            var stagingNotified = false
            fun notifyStagingFinishedOnce() {
                if (!stagingNotified) {
                    stagingNotified = true
                    onStagingFinished?.invoke()
                }
            }
            try {
                stageDir = FileSyncStorage.createUploadStageDir(ctx.cacheDir)
                setActiveStageDir(stageDir)
                val initialLabel = if (uris.size == 1) tr("Invio file…") else trf("Invio %d file…", uris.size)
                _fileTransferStatus.value = stagingStatus(
                    rootName = initialLabel,
                    currentFile = tr("Preparazione file…"),
                    totalFiles = uris.size,
                    excludedDirs = 0,
                )

                val resolver = ctx.contentResolver
                val entries = ArrayList<FfiUploadEntry>(uris.size)
                val usedLower = HashSet<String>(uris.size)
                var totalBytes = 0L

                for ((index, uri) in uris.withIndex()) {
                    if (closed.get() || stagingCancelled.get()) {
                        emitCancelledStatus(initialLabel)
                        return@launch
                    }
                    val rawName = queryDisplayName(ctx, uri)
                    val safeName = FileSyncStorage.sanitizeSegmentName(rawName, "file_${index + 1}")
                    val uniqueName = FileSyncStorage.disambiguateRelPath(safeName, usedLower)
                    val stagedFile = File(stageDir, "f_$index.bin")

                    val copied = when (val outcome = copyUriToFile(resolver, uri, stagedFile, uniqueName)) {
                        CopyOutcome.Cancelled -> {
                            emitCancelledStatus(initialLabel)
                            return@launch
                        }
                        is CopyOutcome.Error -> {
                            emitErrorStatus(initialLabel, outcome.detail, isUpload = true)
                            return@launch
                        }
                        is CopyOutcome.Ok -> outcome.bytes
                    }
                    totalBytes += copied
                    if (totalBytes > MAX_STAGED_TOTAL_BYTES) {
                        emitErrorStatus(initialLabel, tr("Dimensione massima superata (16 GiB)"), isUpload = true)
                        return@launch
                    }
                    entries.add(
                        FfiUploadEntry(
                            localPath = stagedFile.absolutePath,
                            relPath = uniqueName,
                        ),
                    )
                    _fileTransferStatus.value = stagingStatus(
                        rootName = if (entries.size == 1) entries[0].relPath else initialLabel,
                        currentFile = uniqueName,
                        filesDone = index + 1,
                        totalFiles = uris.size,
                        bytesDone = totalBytes,
                        totalBytes = totalBytes,
                        excludedDirs = 0,
                    )
                }

                if (closed.get() || stagingCancelled.get()) {
                    emitCancelledStatus(initialLabel)
                    return@launch
                }

                if (entries.isEmpty()) {
                    emitErrorStatus(initialLabel, tr("Impossibile leggere i file selezionati"), isUpload = true)
                    return@launch
                }

                // All input URIs are now staged in cacheDir; caller may safely finish/release URI grants.
                notifyStagingFinishedOnce()

                val rootName = if (entries.size == 1) {
                    entries[0].relPath
                } else {
                    "Velox_${entries.size}_file"
                }

                val transferId = handle.sendStagedEntries(
                    rootName = rootName,
                    isProject = false,
                    smartExclude = smartExclude,
                    excludedDirsCount = 0u,
                    entries = entries,
                )
                AetherActivityStore.recordFileEvent(
                    fileName = rootName,
                    detail = trf("File inviato: %s", rootName),
                    sourceDevice = localDeviceName(),
                    fromRemote = false,
                )
                pollTransferUntilDone(transferId)
            } catch (e: CancellationException) {
                throw e
            } catch (e: FfiException) {
                emitErrorStatus(tr("Invio file"), formatFfiError(e), isUpload = true)
            } catch (e: RuntimeException) {
                emitErrorStatus(tr("Invio file"), e.message ?: tr("Errore durante l'invio"), isUpload = true)
            } finally {
                notifyStagingFinishedOnce()
                clearAndDeleteStageDir(stageDir)
                transferOpActive.set(false)
            }
        }
    }

    /**
     * Traverses a SAF directory tree via [DocumentsContract] (without extra libraries), skips
     * build/dependency directories when `smartExclude == true`, stages files preserving `relPath`,
     * streams them via `sendStagedEntries`, and cleans up staging upon completion/cancellation.
     */
    fun sendProjectFolderFromTreeUri(treeUri: Uri, smartExclude: Boolean) {
        if (closed.get() || !::handle.isInitialized) return
        val ctx = appContext ?: return
        if (!transferOpActive.compareAndSet(false, true)) {
            postTransferNotice(tr("Trasferimento già in corso"))
            return
        }
        stagingCancelled.set(false)

        sessionScope.launch {
            var stageDir: File? = null
            var rootName = tr("Progetto")
            try {
                stageDir = FileSyncStorage.createUploadStageDir(ctx.cacheDir)
                setActiveStageDir(stageDir)

                val rootDocId = DocumentsContract.getTreeDocumentId(treeUri)
                val rootDocUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, rootDocId)
                val rawRootName = queryDocumentDisplayName(ctx, rootDocUri)
                    ?: rootDocId.substringAfterLast('/').substringAfterLast(':')
                rootName = FileSyncStorage.sanitizeSegmentName(rawRootName, tr("Progetto"))

                _fileTransferStatus.value = stagingStatus(
                    rootName = rootName,
                    currentFile = tr("Scansione cartella…"),
                    totalFiles = 0,
                    excludedDirs = 0,
                )

                val resolver = ctx.contentResolver
                val entries = ArrayList<FfiUploadEntry>()
                val usedLower = HashSet<String>()
                var excludedDirsCount = 0
                var totalBytes = 0L

                val stack = ArrayDeque<Pair<String, String>>()
                stack.addLast(rootDocId to "")

                val projection = arrayOf(
                    DocumentsContract.Document.COLUMN_DOCUMENT_ID,
                    DocumentsContract.Document.COLUMN_DISPLAY_NAME,
                    DocumentsContract.Document.COLUMN_MIME_TYPE,
                )

                while (stack.isNotEmpty()) {
                    if (closed.get() || stagingCancelled.get()) {
                        emitCancelledStatus(rootName)
                        return@launch
                    }
                    val (dirDocId, relPrefix) = stack.removeLast()
                    val childrenUri = DocumentsContract.buildChildDocumentsUriUsingTree(treeUri, dirDocId)

                    val childDirs = ArrayList<Pair<String, String>>()
                    val childFiles = ArrayList<Pair<String, String>>()

                    val queryOk = try {
                        val cursor = resolver.query(childrenUri, projection, null, null, null)
                        if (cursor == null) {
                            false
                        } else {
                            cursor.use { c ->
                                val idCol = c.getColumnIndex(DocumentsContract.Document.COLUMN_DOCUMENT_ID)
                                val nameCol = c.getColumnIndex(DocumentsContract.Document.COLUMN_DISPLAY_NAME)
                                val mimeCol = c.getColumnIndex(DocumentsContract.Document.COLUMN_MIME_TYPE)
                                if (idCol < 0 || nameCol < 0 || mimeCol < 0) return@use

                                while (c.moveToNext()) {
                                    val childId = c.getString(idCol) ?: continue
                                    val rawName = c.getString(nameCol) ?: continue
                                    val mime = c.getString(mimeCol) ?: ""
                                    if (rawName.isEmpty() || rawName == "." || rawName == "..") continue
                                    val safeSeg = FileSyncStorage.sanitizeSegmentName(rawName, "")
                                    if (safeSeg.isEmpty()) continue

                                    if (mime == DocumentsContract.Document.MIME_TYPE_DIR) {
                                        if (smartExclude && isExcludedProjectDirFfi(safeSeg)) {
                                            excludedDirsCount += 1
                                            continue
                                        }
                                        val nextPrefix = if (relPrefix.isEmpty()) safeSeg else "$relPrefix/$safeSeg"
                                        childDirs.add(childId to nextPrefix)
                                    } else {
                                        val relPath = if (relPrefix.isEmpty()) safeSeg else "$relPrefix/$safeSeg"
                                        childFiles.add(childId to relPath)
                                    }
                                }
                            }
                            true
                        }
                    } catch (_: SecurityException) {
                        false
                    } catch (_: IllegalArgumentException) {
                        false
                    }

                    if (!queryOk) {
                        val dirLabel = relPrefix.ifEmpty { rootName }
                        emitErrorStatus(
                            rootName,
                            trf("Impossibile leggere la cartella '%s'", dirLabel),
                            isUpload = true,
                        )
                        return@launch
                    }

                    for (idx in childDirs.indices.reversed()) {
                        stack.addLast(childDirs[idx])
                    }

                    for ((fileDocId, rawRelPath) in childFiles) {
                        if (closed.get() || stagingCancelled.get()) {
                            emitCancelledStatus(rootName)
                            return@launch
                        }
                        if (entries.size >= MAX_STAGED_FILES) {
                            emitErrorStatus(
                                rootName,
                                trf("Limite massimo di %d file superato", MAX_STAGED_FILES),
                                isUpload = true,
                            )
                            return@launch
                        }
                        val uniqueRel = FileSyncStorage.disambiguateRelPath(rawRelPath, usedLower)
                        val fileUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, fileDocId)
                        val stagedFile = File(stageDir, "p_${entries.size}.bin")
                        val copied = when (val outcome = copyUriToFile(resolver, fileUri, stagedFile, uniqueRel)) {
                            CopyOutcome.Cancelled -> {
                                emitCancelledStatus(rootName)
                                return@launch
                            }
                            is CopyOutcome.Error -> {
                                emitErrorStatus(rootName, outcome.detail, isUpload = true)
                                return@launch
                            }
                            is CopyOutcome.Ok -> outcome.bytes
                        }
                        totalBytes += copied
                        if (totalBytes > MAX_STAGED_TOTAL_BYTES) {
                            emitErrorStatus(
                                rootName,
                                tr("Dimensione massima superata (16 GiB)"),
                                isUpload = true,
                            )
                            return@launch
                        }
                        entries.add(
                            FfiUploadEntry(
                                localPath = stagedFile.absolutePath,
                                relPath = uniqueRel,
                            ),
                        )
                        if (entries.size == 1 || entries.size % 8 == 0) {
                            _fileTransferStatus.value = stagingStatus(
                                rootName = rootName,
                                currentFile = uniqueRel,
                                filesDone = entries.size,
                                totalFiles = entries.size,
                                bytesDone = totalBytes,
                                totalBytes = totalBytes,
                                excludedDirs = excludedDirsCount,
                            )
                        }
                    }
                }

                if (closed.get() || stagingCancelled.get()) {
                    emitCancelledStatus(rootName)
                    return@launch
                }

                val transferId = handle.sendStagedEntries(
                    rootName = rootName,
                    isProject = true,
                    smartExclude = smartExclude,
                    excludedDirsCount = excludedDirsCount.toUInt(),
                    entries = entries,
                )
                pollTransferUntilDone(transferId)
            } catch (e: CancellationException) {
                throw e
            } catch (e: FfiException) {
                emitErrorStatus(rootName, formatFfiError(e), isUpload = true)
            } catch (e: RuntimeException) {
                emitErrorStatus(rootName, e.message ?: tr("Errore durante l'invio cartella"), isUpload = true)
            } finally {
                clearAndDeleteStageDir(stageDir)
                transferOpActive.set(false)
            }
        }
    }

    /**
     * Queries a directory on the remote PC off the main thread (`""` lists root bookmarks & drives).
     */
    fun listRemoteDir(path: String) {
        if (closed.get() || !::handle.isInitialized) return
        val reqSeq = listDirRequestSeq.incrementAndGet()
        listDirJob?.cancel()
        _remoteDirLoading.value = true

        listDirJob = sessionScope.launch {
            try {
                val listing = handle.listRemoteDir(path)
                if (!closed.get() && listDirRequestSeq.get() == reqSeq) {
                    _remoteDirListing.value = listing
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: FfiException) {
                if (!closed.get() && listDirRequestSeq.get() == reqSeq) {
                    _remoteDirListing.value = FfiRemoteDirListing(
                        currentPath = path,
                        parentPath = null,
                        entries = emptyList(),
                        error = formatFfiError(e),
                    )
                }
            } catch (e: IllegalStateException) {
                if (!closed.get() && listDirRequestSeq.get() == reqSeq) {
                    _remoteDirListing.value = FfiRemoteDirListing(
                        currentPath = path,
                        parentPath = null,
                        entries = emptyList(),
                        error = e.message ?: tr("Sessione non attiva"),
                    )
                }
            } finally {
                if (listDirRequestSeq.get() == reqSeq) {
                    _remoteDirLoading.value = false
                }
            }
        }
    }

    /**
     * Downloads a remote file or project folder from the PC into the resolved Android receive
     * folder, polling transfer progress every 200ms until completion.
     */
    fun pullRemotePath(remotePath: String, smartExclude: Boolean) {
        val cleanRemote = remotePath.trim()
        if (closed.get() || cleanRemote.isEmpty() || !::handle.isInitialized) return
        val ctx = appContext ?: return
        if (!transferOpActive.compareAndSet(false, true)) {
            postTransferNotice(tr("Trasferimento già in corso"))
            return
        }
        stagingCancelled.set(false)

        sessionScope.launch {
            val fallbackName = cleanRemote.trimEnd('/', '\\')
                .substringAfterLast('/')
                .substringAfterLast('\\')
                .ifBlank { tr("Download") }
            try {
                val destDir = ensureReceiveDirLocked(ctx)
                val transferId = handle.pullRemotePath(
                    remotePath = cleanRemote,
                    destDir = destDir.absolutePath,
                    smartExclude = smartExclude,
                )
                pollTransferUntilDone(transferId)
            } catch (e: CancellationException) {
                throw e
            } catch (e: FfiException) {
                emitErrorStatus(fallbackName, formatFfiError(e), isUpload = false)
            } catch (e: IllegalStateException) {
                emitErrorStatus(fallbackName, e.message ?: tr("Sessione chiusa"), isUpload = false)
            } finally {
                transferOpActive.set(false)
            }
        }
    }

    fun cancelFileTransfer() {
        stagingCancelled.set(true)
        if (closed.get() || !::handle.isInitialized) return
        try {
            handle.cancelFileTransfer()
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
     * Requests the host to switch active capture monitor. Non-blocking; dispatches FFI call on
     * [Dispatchers.IO] with serialized ordering so rapid taps always converge to the latest choice.
     */
    fun switchDisplay(index: Int) {
        if (closed.get() || !::handle.isInitialized) return
        val targetIndex = index.coerceIn(0, UByte.MAX_VALUE.toInt())
        lastDisplaySwitchMs.set(SystemClock.elapsedRealtime())
        _activeDisplayIndex.value = targetIndex
        sessionScope.launch {
            controlMutex.withLock {
                if (closed.get()) return@withLock
                val latestTarget = _activeDisplayIndex.value.coerceIn(0, UByte.MAX_VALUE.toInt())
                try {
                    handle.switchDisplay(latestTarget.toUByte())
                } catch (_: FfiException) {
                    // Best-effort: host may reject or session closing; 1Hz poll reconciles.
                } catch (_: IllegalStateException) {
                    // Handle already destroyed.
                }
            }
        }
    }

    /**
     * Toggles audio mute immediately on the local [AudioPlayer] and notifies the host off the
     * main thread (`Dispatchers.IO`) so the host can pause audio transmission as well.
     */
    fun toggleAudioMute() {
        if (closed.get() || !::handle.isInitialized) return
        synchronized(muteLock) {
            _audioMuted.value = !_audioMuted.value
        }
        sessionScope.launch {
            controlMutex.withLock {
                if (closed.get()) return@withLock
                val latestMuted = _audioMuted.value
                val currentPlayer = synchronized(sinkLock) { audioPlayer }
                currentPlayer?.setMuted(latestMuted)
                try {
                    handle.setAudioMute(latestMuted)
                } catch (_: FfiException) {
                    // Local AudioPlayer stays synced with user's mute toggle.
                } catch (_: IllegalStateException) {
                    // Handle already destroyed.
                }
            }
        }
    }

    /**
     * Dispatches a remote PC power action (Lock / Sleep) off the main thread (`Dispatchers.IO`)
     * and posts a discreet confirmation notice on success.
     */
    fun sendPowerAction(action: FfiRemotePowerAction) {
        if (closed.get() || !::handle.isInitialized) return
        val successNotice = when (action) {
            FfiRemotePowerAction.LOCK -> tr("Comando Blocca schermo inviato")
            FfiRemotePowerAction.SLEEP -> tr("Comando Sospendi PC inviato")
        }
        sessionScope.launch {
            controlMutex.withLock {
                if (closed.get() || !::handle.isInitialized) return@withLock
                try {
                    handle.sendPowerAction(action)
                    postTransferNotice(successNotice)
                } catch (_: FfiException) {
                    if (!closed.get()) {
                        postTransferNotice(tr("Impossibile inviare il comando al PC"))
                    }
                } catch (_: IllegalStateException) {
                    // Handle already destroyed.
                }
            }
        }
    }

    /**
     * Updates the remote PC master volume (0–100%) and mute state on `Dispatchers.IO`,
     * coalescing rapid slider updates so the tunnel is never flooded.
     */
    fun setHostVolume(levelPercent: Int, muted: Boolean) {
        if (closed.get() || !::handle.isInitialized) return
        val keepLevel = levelPercent == HOST_VOLUME_KEEP_LEVEL
        val wireLevel = if (keepLevel) HOST_VOLUME_KEEP_LEVEL else levelPercent.coerceIn(0, 100)
        val shouldLaunch = synchronized(hostVolumeLock) {
            val cur = _hostMediaState.value
            val nextVol = if (keepLevel) cur.volumePercent else wireLevel
            if (!keepLevel) {
                _hostVolumePercent.value = wireLevel
            }
            _hostVolumeMuted.value = muted
            _hostMediaState.value = cur.copy(
                volumePercent = nextVol,
                muted = muted,
            )
            localVolumeGraceUntilMs = SystemClock.elapsedRealtime() + LOCAL_VOLUME_GRACE_MS
            val mergedLevel = if (keepLevel) {
                pendingHostVolume?.first ?: HOST_VOLUME_KEEP_LEVEL
            } else {
                wireLevel
            }
            pendingHostVolume = mergedLevel to muted
            if (!volumeSendRunning) {
                volumeSendRunning = true
                true
            } else {
                false
            }
        }
        if (!shouldLaunch) return
        sessionScope.launch {
            var releasedFlag = false
            try {
                controlMutex.withLock {
                    while (true) {
                        val next = synchronized(hostVolumeLock) {
                            val value = pendingHostVolume
                            pendingHostVolume = null
                            if (value == null || closed.get() || !::handle.isInitialized) {
                                volumeSendRunning = false
                                releasedFlag = true
                                null
                            } else {
                                value
                            }
                        } ?: break
                        try {
                            handle.setHostVolume(next.first.toUByte(), next.second)
                        } catch (_: FfiException) {
                            // Best-effort: host may reject or session closing.
                        } catch (_: IllegalStateException) {
                            synchronized(hostVolumeLock) {
                                pendingHostVolume = null
                                volumeSendRunning = false
                                releasedFlag = true
                            }
                            break
                        }
                    }
                }
            } finally {
                if (!releasedFlag) {
                    synchronized(hostVolumeLock) {
                        volumeSendRunning = false
                    }
                }
            }
        }
    }

    /**
     * Dispatches a remote PC media key action (Play/Pause, Next, Previous, Stop, Volume +/-)
     * off the main thread (`Dispatchers.IO`).
     */
    fun sendMediaAction(action: FfiRemoteMediaAction) {
        sendMediaControlV2(command = action)
    }

    /**
     * Sends an Aether v2 media transport and/or master volume command (`MediaControlV2`) on
     * `Dispatchers.IO`. Rapid volume slider drags are coalesced automatically with a local
     * anti-jitter grace window. Falls back to legacy `setHostVolume` / `sendMediaAction` ONLY if
     * the v2 send itself fails (`!v2Succeeded`), avoiding duplicate execution of toggle commands.
     */
    fun sendMediaControlV2(
        command: FfiRemoteMediaAction? = null,
        volumePercent: Int? = null,
        muted: Boolean? = null,
    ) {
        if (closed.get() || !::handle.isInitialized) return
        if (command == null && volumePercent == null && muted == null) return

        val keepLevel = volumePercent == HOST_VOLUME_KEEP_LEVEL
        val normalizedLevel: Int? = when {
            volumePercent == null || keepLevel -> null
            else -> volumePercent.coerceIn(0, 100)
        }

        if (command == null) {
            val shouldLaunch = synchronized(hostVolumeLock) {
                val cur = _hostMediaState.value
                val nextVol = normalizedLevel ?: cur.volumePercent
                val nextMuted = muted ?: cur.muted
                _hostMediaState.value = cur.copy(
                    volumePercent = nextVol,
                    muted = nextMuted,
                )
                _hostVolumePercent.value = nextVol
                _hostVolumeMuted.value = nextMuted
                localVolumeGraceUntilMs = SystemClock.elapsedRealtime() + LOCAL_VOLUME_GRACE_MS
                val mergedVol = normalizedLevel ?: pendingMediaV2Volume?.first
                val mergedMute = muted ?: pendingMediaV2Volume?.second
                pendingMediaV2Volume = mergedVol to mergedMute
                if (!mediaV2VolumeSendRunning) {
                    mediaV2VolumeSendRunning = true
                    true
                } else {
                    false
                }
            }
            if (!shouldLaunch) return
            sessionScope.launch {
                var releasedFlag = false
                try {
                    controlMutex.withLock {
                        while (true) {
                            val next = synchronized(hostVolumeLock) {
                                val value = pendingMediaV2Volume
                                pendingMediaV2Volume = null
                                if (value == null || closed.get() || !::handle.isInitialized) {
                                    mediaV2VolumeSendRunning = false
                                    releasedFlag = true
                                    null
                                } else {
                                    value
                                }
                            } ?: break
                            val wireVol = next.first?.toUByte()
                            val wireMute = next.second
                            val useV2 = _hostMediaState.value.hasLiveSync
                            var v2Succeeded = false
                            if (useV2) {
                                try {
                                    handle.sendMediaControlV2(
                                        command = null,
                                        volumePercent = wireVol,
                                        muted = wireMute,
                                    )
                                    v2Succeeded = true
                                    localVolumeGraceUntilMs =
                                        SystemClock.elapsedRealtime() + LOCAL_VOLUME_GRACE_MS
                                } catch (_: FfiException) {
                                    // Fall back to legacy below only when v2 send failed.
                                } catch (_: IllegalStateException) {
                                    synchronized(hostVolumeLock) {
                                        pendingMediaV2Volume = null
                                        mediaV2VolumeSendRunning = false
                                        releasedFlag = true
                                    }
                                    break
                                } catch (_: LinkageError) {
                                    // Native library mismatch; fall back to legacy below.
                                }
                            }
                            if (!v2Succeeded && !closed.get()) {
                                try {
                                    val legacyLevel =
                                        (next.first ?: HOST_VOLUME_KEEP_LEVEL).toUByte()
                                    val legacyMuted = wireMute ?: _hostMediaState.value.muted
                                    handle.setHostVolume(legacyLevel, legacyMuted)
                                    localVolumeGraceUntilMs =
                                        SystemClock.elapsedRealtime() + LOCAL_VOLUME_GRACE_MS
                                } catch (_: FfiException) {
                                    // Best-effort legacy fallback.
                                } catch (_: IllegalStateException) {
                                    break
                                }
                            }
                        }
                    }
                } finally {
                    if (!releasedFlag) {
                        synchronized(hostVolumeLock) {
                            mediaV2VolumeSendRunning = false
                        }
                    }
                }
            }
            return
        }

        if (normalizedLevel != null || muted != null) {
            synchronized(hostVolumeLock) {
                val cur = _hostMediaState.value
                val nextVol = normalizedLevel ?: cur.volumePercent
                val nextMuted = muted ?: cur.muted
                _hostMediaState.value = cur.copy(
                    volumePercent = nextVol,
                    muted = nextMuted,
                )
                _hostVolumePercent.value = nextVol
                _hostVolumeMuted.value = nextMuted
                localVolumeGraceUntilMs = SystemClock.elapsedRealtime() + LOCAL_VOLUME_GRACE_MS
            }
        }
        sessionScope.launch {
            controlMutex.withLock {
                if (closed.get() || !::handle.isInitialized) return@withLock
                val useV2 = _hostMediaState.value.hasLiveSync
                var v2Succeeded = false
                if (useV2) {
                    try {
                        handle.sendMediaControlV2(
                            command = command,
                            volumePercent = normalizedLevel?.toUByte(),
                            muted = muted,
                        )
                        v2Succeeded = true
                        if (normalizedLevel != null || muted != null) {
                            localVolumeGraceUntilMs =
                                SystemClock.elapsedRealtime() + LOCAL_VOLUME_GRACE_MS
                        }
                    } catch (_: FfiException) {
                        // Fall back to legacy below only when v2 send failed.
                    } catch (_: IllegalStateException) {
                        return@withLock
                    } catch (_: LinkageError) {
                        // Native library mismatch; fall back to legacy below.
                    }
                }
                if (!v2Succeeded && !closed.get()) {
                    try {
                        handle.sendMediaAction(command)
                        if (normalizedLevel != null || muted != null) {
                            val legacyLevel =
                                (normalizedLevel ?: HOST_VOLUME_KEEP_LEVEL).toUByte()
                            val legacyMuted = muted ?: _hostMediaState.value.muted
                            handle.setHostVolume(legacyLevel, legacyMuted)
                            localVolumeGraceUntilMs =
                                SystemClock.elapsedRealtime() + LOCAL_VOLUME_GRACE_MS
                        }
                    } catch (_: FfiException) {
                        if (!closed.get()) {
                            postTransferNotice(tr("Impossibile inviare il comando multimediale"))
                        }
                    } catch (_: IllegalStateException) {
                        // Handle already destroyed.
                    }
                }
            }
        }
    }

    /**
     * Dismisses the currently displayed PC → Android ReZume banner, if any.
     */
    fun dismissIncomingRezume() {
        _incomingRezume.value = null
    }

    /**
     * Sends a validated `http://` / `https://` URL to the remote PC via Aether `RezumeV2`
     * (falling back cleanly to legacy `OpenUrl` for `v0.22.0` hosts that do not advertise
     * Aether v2 support or if `sendRezumeV2` fails).
     *
     * Returns `true` when the URL is valid and queued for dispatch, `false` otherwise.
     */
    fun sendRezumeUrl(rawUrl: String, title: String = ""): Boolean {
        if (closed.get() || !::handle.isInitialized) return false
        val valid = validateHttpUrlSafe(rawUrl) ?: return false
        val safeTitle = VeloxNotificationListenerService.sanitizeSingleLineUtf8(
            title.ifBlank { extractUrlTitleFallback(valid) },
            MAX_REZUME_TITLE_BYTES,
        )
        val safeSource = VeloxNotificationListenerService.sanitizeSingleLineUtf8(
            localDeviceName(),
            MAX_AETHER_SOURCE_DEVICE_BYTES,
        )
        val handoff = FfiAetherRezumeHandoff(
            handoffId = "rez_${sessionId}_${rezumeSeq.incrementAndGet()}",
            kind = FfiAetherRezumeKind.URL,
            title = safeTitle,
            payload = valid,
            positionSecs = null,
            sourceDevice = safeSource,
        )
        sessionScope.launch {
            controlMutex.withLock {
                if (closed.get() || !::handle.isInitialized) return@withLock
                val useV2 = hostSupportsAetherV2 ||
                    (SystemClock.elapsedRealtime() - connectedAtElapsedMs) < REZUME_V2_PROBE_WINDOW_MS
                var v2Succeeded = false
                if (useV2) {
                    try {
                        handle.sendRezumeV2(handoff)
                        v2Succeeded = true
                        if (!closed.get()) {
                            postTransferNotice(tr("ReZume inviato al PC"))
                        }
                    } catch (_: FfiException) {
                        // Fall back to legacy OpenUrl below.
                    } catch (_: IllegalStateException) {
                        return@withLock
                    } catch (_: LinkageError) {
                        // Native library mismatch; fall back to legacy OpenUrl below.
                    }
                }
                if (!v2Succeeded && !closed.get()) {
                    try {
                        handle.sendOpenUrl(valid)
                        if (!closed.get()) {
                            postTransferNotice(tr("Link aperto sul PC"))
                        }
                    } catch (_: FfiException) {
                        if (!closed.get()) {
                            postTransferNotice(tr("Impossibile aprire il link sul PC"))
                        }
                    } catch (_: IllegalStateException) {
                        // Handle already destroyed.
                    }
                }
            }
        }
        return true
    }

    /**
     * Sends a plain-text continuity note to the remote PC via Aether `RezumeV2(TEXT_NOTE)`.
     */
    fun sendRezumeNote(text: String, title: String = ""): Boolean {
        if (closed.get() || !::handle.isInitialized) return false
        val safeBody = VeloxNotificationListenerService.sanitizeMultiLineUtf8(
            text,
            MAX_REZUME_PAYLOAD_BYTES,
        )
        if (safeBody.isBlank()) return false
        val safeTitle = VeloxNotificationListenerService.sanitizeSingleLineUtf8(
            title,
            MAX_REZUME_TITLE_BYTES,
        )
        val safeSource = VeloxNotificationListenerService.sanitizeSingleLineUtf8(
            localDeviceName(),
            MAX_AETHER_SOURCE_DEVICE_BYTES,
        )
        val handoff = FfiAetherRezumeHandoff(
            handoffId = "note_${sessionId}_${rezumeSeq.incrementAndGet()}",
            kind = FfiAetherRezumeKind.TEXT_NOTE,
            title = safeTitle,
            payload = safeBody,
            positionSecs = null,
            sourceDevice = safeSource,
        )
        sessionScope.launch {
            controlMutex.withLock {
                if (closed.get() || !::handle.isInitialized) return@withLock
                try {
                    handle.sendRezumeV2(handoff)
                    if (!closed.get()) {
                        postTransferNotice(tr("Nota ReZume inviata al PC"))
                    }
                } catch (_: FfiException) {
                    if (!closed.get()) {
                        postTransferNotice(tr("Impossibile inviare la nota ReZume"))
                    }
                } catch (_: IllegalStateException) {
                    // Handle already destroyed.
                } catch (_: LinkageError) {
                    // Native library mismatch.
                }
            }
        }
        return true
    }

    /**
     * Sends a cross-device Drop message (`DropV2`) to the connected host.
     *
     * Auto-detects valid `http://`/`https://` URLs via `validateHttpUrlSafe` as
     * [FfiAetherDropKind.LINK]; all other non-blank text is sent as [FfiAetherDropKind.TEXT].
     * Appends the message optimistically to [dropMessages] / [activityItems] and transmits off
     * the main thread.
     */
    fun sendDropText(text: String): Boolean {
        if (closed.get() || _disconnectReason.value != null || !::handle.isInitialized) return false
        val trimmed = text.trim()
        if (trimmed.isEmpty() || trimmed.indexOf('\u0000') >= 0) return false
        val validUrl = validateHttpUrlSafe(trimmed)
        val kind: FfiAetherDropKind
        val payloadText: String
        if (validUrl != null && validUrl.toByteArray(Charsets.UTF_8).size <= MAX_DROP_TEXT_BYTES) {
            kind = FfiAetherDropKind.LINK
            payloadText = validUrl
        } else {
            val safeBody = VeloxNotificationListenerService.sanitizeMultiLineUtf8(
                trimmed,
                MAX_DROP_TEXT_BYTES,
            )
            if (safeBody.isBlank()) return false
            kind = FfiAetherDropKind.TEXT
            payloadText = safeBody
        }
        val safeSource = VeloxNotificationListenerService.sanitizeSingleLineUtf8(
            localDeviceName(),
            MAX_AETHER_SOURCE_DEVICE_BYTES,
        ).ifBlank { "Velox Android" }
        val safeTarget = VeloxNotificationListenerService.sanitizeSingleLineUtf8(
            hostLabel,
            MAX_AETHER_SOURCE_DEVICE_BYTES,
        ).ifBlank { null }
        val nowUnix = (System.currentTimeMillis() / 1_000L).coerceAtLeast(0L).toULong()
        val msg = FfiAetherDropMessage(
            schemaVersion = AETHER_SCHEMA_VERSION_V1,
            messageId = "drop_${sessionId}_${dropSeq.incrementAndGet()}",
            senderDevice = safeSource,
            targetDevice = safeTarget,
            kind = kind,
            text = payloadText,
            fileName = null,
            fileSize = null,
            sha256Hex = null,
            timestampUnix = nowUnix,
        )
        AetherActivityStore.recordDropMessage(msg, isLocal = true)
        sessionScope.launch {
            controlMutex.withLock {
                if (closed.get() || !::handle.isInitialized) return@withLock
                try {
                    handle.sendDropV2(msg)
                } catch (_: FfiException) {
                    if (!closed.get()) {
                        postTransferNotice(tr("Impossibile inviare il messaggio Drop"))
                    }
                } catch (_: IllegalStateException) {
                    // Handle already destroyed.
                } catch (_: LinkageError) {
                    // Native library mismatch.
                }
            }
        }
        return true
    }

    /**
     * Validates `rawUrl` via the core Rust HTTP/HTTPS validator (`validateHttpUrlFfi`) and opens
     * it on the remote PC using `RezumeV2(URL)` with automatic `v0.22.0` `OpenUrl` fallback.
     */
    fun sendOpenUrl(rawUrl: String): Boolean = sendRezumeUrl(rawUrl)

    /**
     * Sends a sanitized Android notification event (`NotificationV2`) to the connected PC off
     * the main/binder thread (`Dispatchers.IO`).
     */
    fun sendNotificationV2(notification: FfiAetherNotificationBridge) {
        if (closed.get() || _disconnectReason.value != null || !::handle.isInitialized) return
        if (::welcome.isInitialized && welcome.hostPlatform == FfiPlatform.ANDROID) return
        val ctx = appContext ?: defaultAppContext
        if (ctx == null || !VeloxPrefs.isNotificationBridgeEnabled(ctx)) return
        sessionScope.launch {
            controlMutex.withLock {
                if (closed.get() || _disconnectReason.value != null || !::handle.isInitialized) {
                    return@withLock
                }
                try {
                    handle.sendNotificationV2(notification)
                } catch (_: FfiException) {
                    // Best-effort notification bridge push; host may be legacy or closing.
                } catch (_: IllegalStateException) {
                    // Handle already destroyed.
                } catch (_: LinkageError) {
                    // Native library mismatch.
                }
            }
        }
    }

    /**
     * Toggles KVM-only mode (pausing video capture/streaming while keeping input and clipboard
     * active) off the main thread (`Dispatchers.IO`).
     */
    fun setKvmOnlyMode(enabled: Boolean) {
        if (closed.get() || !::handle.isInitialized) return
        sessionScope.launch {
            controlMutex.withLock {
                if (closed.get() || !::handle.isInitialized) return@withLock
                try {
                    handle.setKvmOnlyMode(enabled)
                } catch (_: FfiException) {
                    // Best-effort: host may reject or session closing.
                } catch (_: IllegalStateException) {
                    // Handle already destroyed.
                }
            }
        }
    }

    /**
     * Switches between full video streaming (`FULL_STREAM`) and video-less remote controller
     * modes (`TOUCHPAD_ONLY`, `REMOTE_MEDIA`, `GAMEPAD_ONLY`) without dropping QUIC.
     *
     * In video-less modes: sends `RemoteInputV2(videoEnabled = false)` + idempotent
     * `setKvmOnlyMode(true)` for legacy host compatibility, and mutes the audio stream so the
     * PC runs at 0% GPU encoding and the phone saves battery & bandwidth.
     * Returning to `FULL_STREAM` restores video, audio mute preference, and requests an IDR frame.
     */
    fun setRemoteInputMode(mode: FfiAetherRemoteInputMode) {
        if (closed.get() || !::handle.isInitialized) return
        val videoEnabled = (mode == FfiAetherRemoteInputMode.FULL_STREAM)
        val targetMuted: Boolean = synchronized(muteLock) {
            _remoteInputMode.value = mode
            if (!videoEnabled) {
                if (audioMutedBeforeVideoLess == null) {
                    audioMutedBeforeVideoLess = _audioMuted.value
                }
                _audioMuted.value = true
                true
            } else {
                val restored = audioMutedBeforeVideoLess ?: _audioMuted.value
                audioMutedBeforeVideoLess = null
                _audioMuted.value = restored
                restored
            }
        }
        synchronized(sinkLock) { audioPlayer }?.setMuted(targetMuted)
        sessionScope.launch {
            controlMutex.withLock {
                if (closed.get() || !::handle.isInitialized) return@withLock
                val latestMode = _remoteInputMode.value
                val latestVideoEnabled = (latestMode == FfiAetherRemoteInputMode.FULL_STREAM)
                val latestMuted = _audioMuted.value
                synchronized(sinkLock) { audioPlayer }?.setMuted(latestMuted)
                try {
                    handle.sendRemoteInputV2(
                        FfiAetherRemoteInputControl(
                            mode = latestMode,
                            videoEnabled = latestVideoEnabled,
                            hapticsEnabled = true,
                        ),
                    )
                } catch (_: FfiException) {
                    // Best-effort: host may be legacy; setKvmOnlyMode below covers video pause.
                } catch (_: IllegalStateException) {
                    return@withLock
                } catch (_: LinkageError) {
                    // Native library mismatch.
                }
                try {
                    handle.setKvmOnlyMode(!latestVideoEnabled)
                } catch (_: FfiException) {
                    // Best-effort legacy fallback (idempotent on v2 hosts).
                } catch (_: IllegalStateException) {
                    return@withLock
                }
                try {
                    handle.setAudioMute(latestMuted)
                } catch (_: FfiException) {
                    // Local AudioPlayer stays synced.
                } catch (_: IllegalStateException) {
                    return@withLock
                }
                if (latestVideoEnabled) {
                    requestKeyframeSafe(force = true)
                } else if (latestMode == FfiAetherRemoteInputMode.GAMEPAD_ONLY) {
                    sendNeutralGamepadState(0)
                }
            }
        }
    }

    fun sendMouseRelSafe(dx: Int, dy: Int) {
        if (closed.get() || !::handle.isInitialized) return
        if (dx == 0 && dy == 0) return
        val clampedDx = dx.coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()).toShort()
        val clampedDy = dy.coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()).toShort()
        try {
            handle.sendMouseRel(clampedDx, clampedDy)
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        }
    }

    fun sendMouseButtonSafe(button: FfiMouseButton, pressed: Boolean) {
        if (closed.get() || !::handle.isInitialized) return
        try {
            handle.sendMouseButton(button, pressed)
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        }
    }

    fun sendMouseScrollSafe(dx: Int, dy: Int) {
        if (closed.get() || !::handle.isInitialized) return
        if (dx == 0 && dy == 0) return
        val clampedDx = dx.coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()).toShort()
        val clampedDy = dy.coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()).toShort()
        try {
            handle.sendMouseScroll(clampedDx, clampedDy)
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        }
    }

    fun getCurrentRttMsSafe(): Int {
        if (closed.get() || !::handle.isInitialized) return 0
        return try {
            handle.getCurrentRttMs().toInt()
        } catch (_: IllegalStateException) {
            0
        } catch (_: LinkageError) {
            0
        }
    }

    /**
     * Toggles Host Privacy Mode ("Schermo Nero PC") off the main thread (`Dispatchers.IO`).
     */
    fun setPrivacyMode(enabled: Boolean) {
        if (closed.get() || !::handle.isInitialized) return
        val previous = _privacyModeEnabled.value
        _privacyModeEnabled.value = enabled
        sessionScope.launch {
            controlMutex.withLock {
                if (closed.get() || !::handle.isInitialized) return@withLock
                try {
                    handle.setPrivacyMode(enabled)
                    if (!closed.get()) {
                        postTransferNotice(
                            if (enabled) tr("Schermo nero PC attivato") else tr("Schermo nero PC disattivato"),
                        )
                    }
                } catch (_: FfiException) {
                    if (!closed.get()) {
                        _privacyModeEnabled.value = previous
                        postTransferNotice(tr("Modalità schermo nero non disponibile sull'host"))
                    }
                } catch (_: IllegalStateException) {
                    _privacyModeEnabled.value = previous
                }
            }
        }
    }

    /**
     * Switches between Standard 4:2:0 and Sharp 4:4:4 chroma subsampling off the main thread.
     */
    fun setChromaMode(mode: FfiChromaMode, showNotice: Boolean = true) {
        if (closed.get() || !::handle.isInitialized) return
        val previous = _chromaMode.value
        _chromaMode.value = mode
        sessionScope.launch {
            controlMutex.withLock {
                if (closed.get() || !::handle.isInitialized) return@withLock
                try {
                    handle.setChromaMode(mode)
                    if (showNotice && !closed.get()) {
                        postTransferNotice(
                            if (mode == FfiChromaMode.SHARP444) {
                                tr("Nitidezza 4:4:4 attivata")
                            } else {
                                tr("Modalità colore Standard 4:2:0")
                            },
                        )
                    }
                } catch (_: FfiException) {
                    if (!closed.get()) {
                        _chromaMode.value = previous
                        if (showNotice) {
                            postTransferNotice(tr("Cambio chroma 4:4:4 non supportato dall'host"))
                        }
                    }
                } catch (_: IllegalStateException) {
                    _chromaMode.value = previous
                }
            }
        }
    }

    /**
     * Sends an XInput-compatible gamepad state snapshot as a zero-HoL `0x47` QUIC datagram.
     */
    fun sendGamepadState(state: FfiGamepadState) {
        if (closed.get() || !::handle.isInitialized) return
        try {
            handle.sendGamepadState(state)
        } catch (_: FfiException) {
            // Best-effort low-latency datagram drop on disconnect/congestion.
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        }
    }

    /**
     * Immediately transmits a neutral Xbox 360 state (`0, 0, 0, 0, 0, 0, 0, 0`) so Windows
     * `ViGEmBus` plugs `Controller (Xbox 360 For Windows)` into `joy.cpl` and XInput at `t = 0 ms`.
     */
    fun sendNeutralGamepadState(controllerIdx: Int = 0) {
        sendGamepadState(
            FfiGamepadState(
                controllerIdx = controllerIdx.coerceIn(0, MAX_GAMEPAD_SLOTS - 1).toUByte(),
                buttons = 0u,
                leftTrigger = 0u,
                rightTrigger = 0u,
                thumbLx = 0,
                thumbLy = 0,
                thumbRx = 0,
                thumbRy = 0,
            ),
        )
    }

    fun clearPcRequestedGamepadMode() {
        _pcRequestedGamepadMode.value = null
    }

    /**
     * Sends a collaborative laser pointer ping at normalized screen coordinates (`0..65535`)
     * with color index `0..7` off the main thread (`Dispatchers.IO`), appending the local ping
     * immediately for 0 ms visual feedback without blocking UI gestures.
     */
    fun sendLaserPing(xNorm: Int, yNorm: Int, colorIdx: Int = 0): Boolean {
        if (closed.get() || _disconnectReason.value != null || !::handle.isInitialized) return false
        val clampedX = xNorm.coerceIn(0, 65_535)
        val clampedY = yNorm.coerceIn(0, 65_535)
        val clampedColor = colorIdx.coerceIn(0, MAX_LASER_COLOR_IDX)
        appendLaserPing(
            xNorm = clampedX,
            yNorm = clampedY,
            colorIdx = clampedColor,
        )
        sessionScope.launch {
            if (closed.get() || !::handle.isInitialized) return@launch
            try {
                handle.sendLaserPing(
                    xNorm = clampedX.toUShort(),
                    yNorm = clampedY.toUShort(),
                    colorIdx = clampedColor.toUByte(),
                )
            } catch (_: FfiException) {
                // Best-effort transient laser ping send.
            } catch (_: IllegalStateException) {
                // Handle already destroyed.
            } catch (_: LinkageError) {
                // Native library mismatch.
            }
        }
        return true
    }

    private fun attachVisualCallbacks(clientHandle: VeloxClientHandle) {
        try {
            clientHandle.setCursorShapeCallback(
                object : CursorShapeCallback {
                    override fun onCursorShape(shape: FfiCursorShape) {
                        if (closed.get()) return
                        _cursorShape.value = shape
                    }
                },
            )
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        } catch (_: LinkageError) {
            // Native library mismatch.
        }
        try {
            clientHandle.setLaserPingCallback(
                object : LaserPingCallback {
                    override fun onLaserPing(ping: FfiLaserPing) {
                        if (closed.get()) return
                        appendLaserPing(
                            xNorm = ping.xNorm.toInt(),
                            yNorm = ping.yNorm.toInt(),
                            colorIdx = ping.colorIdx.toInt(),
                        )
                    }
                },
            )
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        } catch (_: LinkageError) {
            // Native library mismatch.
        }
        try {
            clientHandle.setClipboardV2Callback(
                object : ClipboardV2Callback {
                    override fun onClipboardV2(payload: FfiAetherClipboard) {
                        if (closed.get()) return
                        hostSupportsAetherV2 = true
                        handleIncomingClipboardV2(payload)
                    }
                },
            )
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        } catch (_: LinkageError) {
            // Native library mismatch.
        }
        try {
            clientHandle.setMediaControlV2Callback(
                object : MediaControlV2Callback {
                    override fun onMediaControlV2(control: FfiAetherMediaControl) {
                        if (closed.get()) return
                        hostSupportsAetherV2 = true
                        applyIncomingMediaControlV2(control)
                    }
                },
            )
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        } catch (_: LinkageError) {
            // Native library mismatch.
        }
        try {
            clientHandle.setFileTransferV2Callback(
                object : FileTransferV2Callback {
                    override fun onFileTransferV2(control: FfiAetherFileTransferControl) {
                        if (closed.get()) return
                        hostSupportsAetherV2 = true
                        _latestFileTransferV2.value = control
                        if (control.action == "progress" || control.action == "completed") {
                            refreshTransferStatusSnapshot()
                        }
                    }
                },
            )
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        } catch (_: LinkageError) {
            // Native library mismatch.
        }
        try {
            clientHandle.setTelemetryV2Callback(
                object : TelemetryV2Callback {
                    override fun onTelemetryV2(telemetry: FfiAetherDeviceTelemetry) {
                        if (closed.get()) return
                        hostSupportsAetherV2 = true
                        _hostDeviceTelemetry.value = HostTelemetryState(
                            batteryPct = telemetry.batteryPct?.toInt()?.takeIf { it in 0..100 },
                            charging = telemetry.charging,
                            rttMs = telemetry.rttMs?.toInt(),
                            networkKind = telemetry.networkKind,
                            cpuPct = telemetry.cpuPct?.toInt()?.takeIf { it in 0..100 },
                            gpuPct = telemetry.gpuPct?.toInt()?.takeIf { it in 0..100 },
                            wolCapable = telemetry.wolCapable,
                        )
                    }
                },
            )
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        } catch (_: LinkageError) {
            // Native library mismatch.
        }
        try {
            clientHandle.setRemoteInputV2Callback(
                object : RemoteInputV2Callback {
                    override fun onRemoteInputV2(control: FfiAetherRemoteInputControl) {
                        if (closed.get()) return
                        hostSupportsAetherV2 = true
                        synchronized(muteLock) {
                            _remoteInputMode.value = control.mode
                        }
                    }
                },
            )
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        } catch (_: LinkageError) {
            // Native library mismatch.
        }
        try {
            clientHandle.setRezumeV2Callback(
                object : RezumeV2Callback {
                    override fun onRezumeV2(handoff: FfiAetherRezumeHandoff) {
                        if (closed.get()) return
                        hostSupportsAetherV2 = true
                        handleIncomingRezumeV2(handoff)
                    }
                },
            )
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        } catch (_: LinkageError) {
            // Native library mismatch.
        }
        try {
            clientHandle.setNotificationV2Callback(
                object : NotificationV2Callback {
                    override fun onNotificationV2(notification: FfiAetherNotificationBridge) {
                        if (closed.get()) return
                        hostSupportsAetherV2 = true
                        handleIncomingNotificationV2(notification)
                    }
                },
            )
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        } catch (_: LinkageError) {
            // Native library mismatch.
        }
        try {
            clientHandle.setDropV2Callback(
                object : DropV2Callback {
                    override fun onDropV2(message: FfiAetherDropMessage) {
                        if (closed.get()) return
                        hostSupportsAetherV2 = true
                        handleIncomingDropV2(message)
                    }
                },
            )
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        } catch (_: LinkageError) {
            // Native library mismatch.
        }
        try {
            clientHandle.setPhoneControlV2Callback(
                object : PhoneControlV2Callback {
                    override fun onPhoneControlV2(control: FfiAetherPhoneControl) {
                        if (closed.get()) return
                        hostSupportsAetherV2 = true
                        handleIncomingPhoneControlV2(control)
                    }
                },
            )
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        } catch (_: LinkageError) {
            // Native library mismatch.
        }
        try {
            clientHandle.setPhoneDataV2Callback(
                object : PhoneDataV2Callback {
                    override fun onPhoneDataV2(data: FfiAetherPhoneData) {
                        if (closed.get()) return
                        hostSupportsAetherV2 = true
                        handleIncomingPhoneDataV2(data)
                    }
                },
            )
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        } catch (_: LinkageError) {
            // Native library mismatch.
        }
        try {
            clientHandle.setHostWolInfoCallback(
                object : HostWolInfoCallback {
                    override fun onHostWolInfo(macAddress: String, lanIp: String?) {
                        if (closed.get()) return
                        persistLearnedHostWolInfo(macAddress, lanIp)
                    }
                },
            )
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        } catch (_: LinkageError) {
            // Native library mismatch.
        }
        try {
            clientHandle.setCompanionV3Callback(
                object : CompanionV3Callback {
                    override fun onCompanionV3(packet: FfiAetherCompanionPacket) {
                        if (closed.get()) return
                        hostSupportsAetherV2 = true
                        handleIncomingCompanionV3(packet)
                    }
                },
            )
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        } catch (_: LinkageError) {
            // Native library mismatch.
        }
    }

    private fun persistLearnedHostWolInfo(macAddress: String, @Suppress("UNUSED_PARAMETER") lanIp: String?) {
        val cleanMac = VeloxPrefs.normalizeMacAddress(macAddress) ?: return
        val ctx = (appContext ?: defaultAppContext)?.applicationContext
        if (ctx == null) {
            pendingHostWolMac = cleanMac
            return
        }
        val peerCert = (if (::welcome.isInitialized) welcome.peerCertSha256 else null)
            ?.trim()
            ?.takeIf { it.length == 64 }
            ?: expectedPeerCertSha256?.trim()?.takeIf { it.length == 64 }
        val peerVeloxId = peerCert?.let { cert ->
            try {
                deriveVeloxId(cert).trim().takeIf { it.isNotEmpty() }
            } catch (_: LinkageError) {
                null
            } catch (_: RuntimeException) {
                null
            }
        }
        if (peerVeloxId == null) {
            pendingHostWolMac = cleanMac
            return
        }
        pendingHostWolMac = null
        sessionScope.launch {
            VeloxPrefs.updateSavedFriendMacAddress(ctx, peerVeloxId, cleanMac)
        }
    }

    private fun ensurePhoneQuickActionsBridge(context: Context?): PhoneQuickActionsBridge? {
        if (closed.get()) return null
        if (::welcome.isInitialized && welcome.hostPlatform == FfiPlatform.ANDROID) return null
        val ctx = (context ?: appContext ?: defaultAppContext)?.applicationContext ?: return null
        synchronized(sinkLock) {
            if (closed.get()) return null
            phoneQuickActionsBridge?.let { return it }
            val created = PhoneQuickActionsBridge(
                context = ctx,
                sendStateReport = { report -> sendPhoneControlV2Safe(report) },
                dispatchAsync = { block ->
                    if (!closed.get()) {
                        sessionScope.launch {
                            phoneControlMutex.withLock {
                                if (!closed.get()) {
                                    block()
                                }
                            }
                        }
                    }
                },
            )
            phoneQuickActionsBridge = created
            return created
        }
    }

    private fun sendInitialPhoneStateIfReady() {
        if (closed.get() || !::handle.isInitialized || !::welcome.isInitialized) return
        if (welcome.hostPlatform == FfiPlatform.ANDROID) return
        val bridge = ensurePhoneQuickActionsBridge(appContext ?: defaultAppContext) ?: return
        if (!initialPhoneStateSent.compareAndSet(false, true)) return
        sessionScope.launch {
            phoneControlMutex.withLock {
                if (!closed.get()) {
                    bridge.sendCurrentState()
                }
            }
        }
    }

    private fun handleIncomingPhoneControlV2(control: FfiAetherPhoneControl) {
        if (closed.get()) return
        val bridge = ensurePhoneQuickActionsBridge(appContext ?: defaultAppContext) ?: return
        sessionScope.launch {
            phoneControlMutex.withLock {
                if (!closed.get()) {
                    bridge.handleIncomingCommand(control)
                }
            }
        }
    }

    fun sendPhoneControlV2Safe(control: FfiAetherPhoneControl): Boolean {
        if (closed.get() || !::handle.isInitialized) return false
        return try {
            handle.sendPhoneControlV2(control)
            true
        } catch (_: FfiException) {
            false
        } catch (_: IllegalStateException) {
            false
        } catch (_: LinkageError) {
            false
        }
    }

    private fun ensurePhoneDataBridge(context: Context?): PhoneDataBridge? {
        if (closed.get()) return null
        val ctx = (context ?: appContext ?: defaultAppContext)?.applicationContext ?: return null
        synchronized(sinkLock) {
            if (closed.get()) return null
            phoneDataBridge?.let { return it }
            val created = PhoneDataBridge(
                context = ctx,
                sessionId = sessionId,
                sendPhoneData = { payload -> sendPhoneDataV2Safe(payload) },
            )
            phoneDataBridge = created
            return created
        }
    }

    private fun handleIncomingPhoneDataV2(data: FfiAetherPhoneData) {
        if (closed.get()) return
        val bridge = ensurePhoneDataBridge(appContext ?: defaultAppContext) ?: return
        sessionScope.launch {
            if (data.kind == FfiAetherPhoneDataKind.TAKE_REMOTE_PHOTO) {
                if (!closed.get()) {
                    bridge.handleTakeRemotePhoto(data)
                }
                return@launch
            }
            phoneDataMutex.withLock {
                if (!closed.get()) {
                    bridge.handleIncomingCommand(data)
                }
            }
        }
    }

    fun sendPhoneDataV2Safe(data: FfiAetherPhoneData): Boolean {
        if (closed.get() || !::handle.isInitialized) return false
        return try {
            handle.sendPhoneDataV2(data)
            true
        } catch (_: FfiException) {
            false
        } catch (_: IllegalStateException) {
            false
        } catch (_: LinkageError) {
            false
        }
    }

    private fun ensurePhoneCompanionV3Bridge(context: Context?): PhoneCompanionV3Bridge? {
        if (closed.get()) return null
        if (::welcome.isInitialized && welcome.hostPlatform == FfiPlatform.ANDROID) return null
        val ctx = (context ?: appContext ?: defaultAppContext)?.applicationContext ?: return null
        synchronized(sinkLock) {
            if (closed.get()) return null
            phoneCompanionV3Bridge?.let { return it }
            val created = PhoneCompanionV3Bridge(
                context = ctx,
                sessionId = sessionId,
                sendPacket = { packet -> sendCompanionV3Safe(packet) },
                sendDriveFiles = { entries -> sendVeloxDriveEntries(entries) },
                onGamepadModeRequest = { enabled, controllerIdx ->
                    handleIncomingGamepadModeRequest(enabled, controllerIdx)
                },
            )
            phoneCompanionV3Bridge = created
            return created
        }
    }

    private fun handleIncomingCompanionV3(packet: FfiAetherCompanionPacket) {
        if (closed.get()) return
        val bridge = ensurePhoneCompanionV3Bridge(appContext ?: defaultAppContext) ?: return
        bridge.handleIncomingPacket(packet)
    }

    fun sendCompanionV3Safe(packet: FfiAetherCompanionPacket): Boolean {
        if (closed.get() || !::handle.isInitialized) return false
        return try {
            handle.sendCompanionV3(packet)
            true
        } catch (_: FfiException) {
            false
        } catch (_: IllegalStateException) {
            false
        } catch (_: LinkageError) {
            false
        }
    }

    private fun handleIncomingGamepadModeRequest(enabled: Boolean, controllerIdx: Int) {
        if (closed.get()) return
        _pcRequestedGamepadMode.value = enabled
        sendNeutralGamepadState(controllerIdx)
        val ctx = appContext ?: defaultAppContext
        val companionConn = CompanionSessionManager.state.value as? CompanionLinkState.Connected
        val isBackgroundCompanion = companionConn != null &&
            (companionConn.session === this || companionConn.session.sessionId == sessionId) &&
            !companionConn.promotedToUi

        if (enabled) {
            if (_remoteInputMode.value != FfiAetherRemoteInputMode.FULL_STREAM) {
                setRemoteInputMode(FfiAetherRemoteInputMode.GAMEPAD_ONLY)
            }
            if (isBackgroundCompanion && ctx != null) {
                VeloxPhoneLinkService.setPcGamepadQuickOpenRequested(ctx, true)
            }
        } else {
            if (ctx != null) {
                VeloxPhoneLinkService.setPcGamepadQuickOpenRequested(ctx, false)
            }
            if (isBackgroundCompanion && _remoteInputMode.value == FfiAetherRemoteInputMode.GAMEPAD_ONLY) {
                setRemoteInputMode(FfiAetherRemoteInputMode.REMOTE_MEDIA)
            }
        }
    }

    fun respondBiometricUnlock(challengeNonce: ByteArray, approved: Boolean): Boolean {
        val bridge = ensurePhoneCompanionV3Bridge(appContext ?: defaultAppContext) ?: return false
        return bridge.sendBiometricUnlockResponse(challengeNonce, approved)
    }

    fun resumeWebcamAfterPermissionGrant(request: WebcamPermissionRequest) {
        val bridge = ensurePhoneCompanionV3Bridge(appContext ?: defaultAppContext) ?: return
        bridge.resumeWebcamAfterPermissionGrant(request)
    }

    fun resumeWebcamFromForeground(request: WebcamForegroundRequest) {
        val bridge = ensurePhoneCompanionV3Bridge(appContext ?: defaultAppContext) ?: return
        bridge.resumeWebcamFromForeground(request)
    }

    fun triggerVeloxDriveSyncNow() {
        if (closed.get()) return
        val bridge = ensurePhoneCompanionV3Bridge(appContext ?: defaultAppContext) ?: return
        sessionScope.launch {
            if (!closed.get()) {
                bridge.triggerDriveSyncCheck()
            }
        }
    }

    private fun sendVeloxDriveEntries(entries: List<FfiUploadEntry>): Boolean {
        if (closed.get() || entries.isEmpty() || !::handle.isInitialized) return false
        val startDrain: Boolean
        synchronized(veloxDriveUploadLock) {
            for (entry in entries) {
                val cleanRel = PhoneCompanionV3Bridge.validateDriveRelPathSafe(entry.relPath) ?: continue
                pendingVeloxDriveUploads[cleanRel] = FfiUploadEntry(
                    localPath = entry.localPath,
                    relPath = cleanRel,
                )
            }
            if (pendingVeloxDriveUploads.isEmpty()) return false
            if (veloxDriveUploadRunning) {
                startDrain = false
            } else {
                veloxDriveUploadRunning = true
                startDrain = true
            }
        }
        if (startDrain) {
            sessionScope.launch(Dispatchers.IO) {
                drainPendingVeloxDriveUploads()
            }
        }
        return true
    }

    private suspend fun drainPendingVeloxDriveUploads() {
        var releasedOwnership = false
        var timedOutWaitingForTransferSlot = false
        try {
            // Brief 25 ms coalescing window so bursts of incoming DRIVE_PULL_FILE requests
            // merge into a single multi-entry `VeloxDrive` project transfer preserving subfolders.
            delay(25L)
            while (true) {
                val hasWork = synchronized(veloxDriveUploadLock) {
                    if (closed.get()) {
                        pendingVeloxDriveUploads.clear()
                        veloxDriveUploadRunning = false
                        releasedOwnership = true
                        false
                    } else if (pendingVeloxDriveUploads.isEmpty()) {
                        veloxDriveUploadRunning = false
                        releasedOwnership = true
                        false
                    } else {
                        true
                    }
                }
                if (!hasWork) return

                var waitedMs = 0L
                while (!closed.get() && !transferOpActive.compareAndSet(false, true)) {
                    if (waitedMs >= 60_000L) {
                        timedOutWaitingForTransferSlot = true
                        return
                    }
                    delay(150L)
                    waitedMs += 150L
                }
                if (closed.get()) {
                    transferOpActive.set(false)
                    return
                }

                val batch: List<FfiUploadEntry> = synchronized(veloxDriveUploadLock) {
                    val snapshot = pendingVeloxDriveUploads.values.toList()
                    pendingVeloxDriveUploads.clear()
                    snapshot
                }
                if (batch.isEmpty()) {
                    transferOpActive.set(false)
                    continue
                }

                try {
                    val transferId = handle.sendStagedEntries(
                        rootName = PhoneCompanionV3Bridge.VELOX_DRIVE_DIR_NAME,
                        isProject = true,
                        smartExclude = false,
                        excludedDirsCount = 0u,
                        entries = batch,
                    )
                    pollTransferUntilDone(transferId)
                } catch (_: FfiException) {
                    // Best-effort Drive background push.
                } catch (_: IllegalStateException) {
                    // Handle closed during push.
                } catch (_: LinkageError) {
                    // Native library mismatch.
                } finally {
                    transferOpActive.set(false)
                }
            }
        } finally {
            if (!releasedOwnership) {
                var relaunch = false
                synchronized(veloxDriveUploadLock) {
                    if (closed.get()) {
                        pendingVeloxDriveUploads.clear()
                        veloxDriveUploadRunning = false
                    } else if (pendingVeloxDriveUploads.isEmpty()) {
                        veloxDriveUploadRunning = false
                    } else {
                        relaunch = true
                    }
                }
                if (relaunch) {
                    val launched = runCatching {
                        sessionScope.launch(Dispatchers.IO) {
                            if (timedOutWaitingForTransferSlot) {
                                delay(1_000L)
                            }
                            drainPendingVeloxDriveUploads()
                        }
                    }.isSuccess
                    if (!launched) {
                        synchronized(veloxDriveUploadLock) {
                            veloxDriveUploadRunning = false
                        }
                    }
                }
            }
        }
    }

    /**
     * Asynchronously pushes the full `t = 0 ms` Phone Link snapshot to the connected PC
     * on `Dispatchers.IO`, coalescing concurrent triggers cleanly:
     * 1. Live `PhoneQuickActionsBridge` `StateReport` (battery, network, DND, ringer, torch, storage, call)
     * 2. Existing active unread notifications (`NotificationV2`) + `36x36` PNG `AppIconReport`s
     * 3. Initial `PhoneDataV2` snapshot (recent Gallery photos + top 10 thumbnails, SMS threads, Contacts)
     * 4. Installed launchable Android apps (`PhoneAppsReport` + throttled `AppIconReport`s)
     * 5. `VeloxDrive` `DriveManifestReport` / delta sync check (when enabled)
     */
    fun triggerImmediatePhoneLinkSync() {
        if (closed.get() || !::handle.isInitialized || !::welcome.isInitialized) return
        if (welcome.hostPlatform == FfiPlatform.ANDROID) return
        val ctx = (appContext ?: defaultAppContext)?.applicationContext ?: return
        syncNotificationBridgeRegistration()

        if (!phoneLinkSyncInFlight.compareAndSet(false, true)) {
            phoneLinkSyncAgain.set(true)
            return
        }

        sessionScope.launch {
            try {
                do {
                    phoneLinkSyncAgain.set(false)
                    if (closed.get()) break
                    runImmediatePhoneLinkSyncPass(ctx)
                } while (!closed.get() && phoneLinkSyncAgain.compareAndSet(true, false))
            } finally {
                phoneLinkSyncInFlight.set(false)
            }
        }
    }

    private suspend fun runImmediatePhoneLinkSyncPass(ctx: Context) {
        if (closed.get()) return
        val quickBridge = ensurePhoneQuickActionsBridge(ctx)
        val dataBridge = ensurePhoneDataBridge(ctx)
        val companionBridge = ensurePhoneCompanionV3Bridge(ctx)

        // 1. Live StateReport (battery, charging, network, DND, ringer, torch, storage, call state)
        if (quickBridge != null && !closed.get()) {
            initialPhoneStateSent.set(true)
            phoneControlMutex.withLock {
                if (!closed.get()) {
                    quickBridge.sendCurrentState()
                }
            }
        }

        // 2. Active unread notifications snapshot + their 36x36 PNG app icons
        if (!closed.get() &&
            VeloxPrefs.isNotificationBridgeEnabled(ctx) &&
            VeloxNotificationListenerService.isNotificationAccessEnabled(ctx)
        ) {
            val activeNotifs = VeloxNotificationListenerService.snapshotActiveNotifications(maxCount = 15)
            val notifPackages = LinkedHashSet<String>(activeNotifs.size)
            for (notif in activeNotifs) {
                if (closed.get()) return
                sendNotificationV2(notif)
                if (notif.packageName.isNotBlank()) {
                    notifPackages.add(notif.packageName)
                }
            }
            if (notifPackages.isNotEmpty() && companionBridge != null && !closed.get()) {
                companionBridge.pushIconsForPackages(notifPackages)
            }
        }

        // 3. Initial PhoneDataV2 snapshot (Gallery photos + top 10 thumbs, SMS threads, Contacts)
        if (dataBridge != null && !closed.get()) {
            if (PhoneDataBridge.hasPhotosPermission(ctx)) {
                phoneDataMutex.withLock {
                    if (!closed.get()) {
                        dataBridge.handleIncomingCommand(
                            syntheticPhoneDataRequest(
                                requestId = "sync0_photos",
                                kind = FfiAetherPhoneDataKind.REQUEST_PHOTO_LIST,
                                limit = 10u,
                            ),
                        )
                    }
                }
            }
            val hasReadSms = ContextCompat.checkSelfPermission(
                ctx,
                Manifest.permission.READ_SMS,
            ) == PackageManager.PERMISSION_GRANTED
            if (hasReadSms && !closed.get()) {
                phoneDataMutex.withLock {
                    if (!closed.get()) {
                        dataBridge.handleIncomingCommand(
                            syntheticPhoneDataRequest(
                                requestId = "sync0_sms",
                                kind = FfiAetherPhoneDataKind.REQUEST_SMS_THREADS,
                                limit = 25u,
                            ),
                        )
                    }
                }
            }
            if (PhoneDataBridge.hasContactsPermission(ctx) && !closed.get()) {
                phoneDataMutex.withLock {
                    if (!closed.get()) {
                        dataBridge.handleIncomingCommand(
                            syntheticPhoneDataRequest(
                                requestId = "sync0_contacts",
                                kind = FfiAetherPhoneDataKind.REQUEST_CONTACTS,
                                limit = 120u,
                            ),
                        )
                    }
                }
            }
        }

        // 4. Installed launchable Android apps (PhoneAppsReport + throttled AppIconReports)
        if (companionBridge != null && !closed.get()) {
            companionBridge.pushInstalledAppsSnapshot()
        }

        // 5. VeloxDrive manifest / delta sync check (if enabled)
        if (companionBridge != null && !closed.get() && VeloxPrefs.isVeloxDriveEnabled(ctx)) {
            companionBridge.triggerDriveSyncCheck()
        }
    }

    private fun syntheticPhoneDataRequest(
        requestId: String,
        kind: FfiAetherPhoneDataKind,
        limit: UByte,
    ): FfiAetherPhoneData = FfiAetherPhoneData(
        schemaVersion = AETHER_SCHEMA_VERSION_V1,
        requestId = requestId,
        kind = kind,
        limit = limit,
        offset = 0u,
        totalCount = 0u,
        ok = true,
        permissionMissing = false,
        detail = "",
        address = "",
        body = "",
        album = null,
        photoId = "",
        fileName = "",
        totalSize = 0uL,
        chunkOffset = 0uL,
        chunkData = ByteArray(0),
        eof = true,
        sha256Hex = null,
        query = "",
        phoneNumber = "",
        captureMode = FfiAetherRemoteCaptureMode.PHOTO,
        threads = emptyList(),
        items = emptyList(),
        contacts = emptyList(),
        timestampUnix = 0uL,
    )

    fun streamCapturedRemotePhoto(
        requestId: String,
        photoFile: File,
        mode: FfiAetherRemoteCaptureMode,
    ) {
        if (closed.get()) {
            runCatching { photoFile.delete() }
            return
        }
        val bridge = ensurePhoneDataBridge(appContext ?: defaultAppContext)
        if (bridge == null) {
            runCatching { photoFile.delete() }
            return
        }
        sessionScope.launch {
            try {
                phoneDataMutex.withLock {
                    if (!closed.get()) {
                        bridge.streamCapturedPhotoFile(requestId, photoFile, mode)
                    } else {
                        runCatching { photoFile.delete() }
                    }
                }
            } finally {
                runCatching { photoFile.delete() }
            }
        }
    }

    fun notifyRemotePhotoStatus(requestId: String, ok: Boolean, detail: String) {
        if (closed.get()) return
        val bridge = ensurePhoneDataBridge(appContext ?: defaultAppContext) ?: return
        sessionScope.launch {
            if (!closed.get()) {
                bridge.sendRemotePhotoStatus(requestId, ok = ok, detail = detail)
            }
        }
    }

    private fun handleIncomingDropV2(message: FfiAetherDropMessage) {
        if (closed.get()) return
        val safeSender = VeloxNotificationListenerService.sanitizeSingleLineUtf8(
            message.senderDevice,
            MAX_AETHER_SOURCE_DEVICE_BYTES,
        ).ifBlank { hostLabel }
        val safeText = when (message.kind) {
            FfiAetherDropKind.LINK -> validateHttpUrlSafe(message.text) ?: return
            else -> VeloxNotificationListenerService.sanitizeMultiLineUtf8(
                message.text,
                MAX_DROP_TEXT_BYTES,
            )
        }
        if (safeText.isBlank() && message.fileName.isNullOrBlank()) return
        val safeFileName = message.fileName?.let {
            VeloxNotificationListenerService.sanitizeSingleLineUtf8(it, MAX_DROP_FILE_NAME_BYTES)
                .ifBlank { null }
        }
        val normalizedTs = if (message.timestampUnix > 0uL) {
            message.timestampUnix
        } else {
            (System.currentTimeMillis() / 1_000L).coerceAtLeast(0L).toULong()
        }
        val sanitized = message.copy(
            senderDevice = safeSender,
            text = safeText,
            fileName = safeFileName,
            timestampUnix = normalizedTs,
        )
        AetherActivityStore.recordDropMessage(sanitized, isLocal = false)
        postTransferNotice(trf("Drop da %s", safeSender))
    }

    private fun handleIncomingRezumeV2(handoff: FfiAetherRezumeHandoff) {
        if (closed.get()) return
        val safeTitle = VeloxNotificationListenerService.sanitizeSingleLineUtf8(
            handoff.title,
            MAX_REZUME_TITLE_BYTES,
        )
        val safeSource = VeloxNotificationListenerService.sanitizeSingleLineUtf8(
            handoff.sourceDevice,
            MAX_AETHER_SOURCE_DEVICE_BYTES,
        )
        when (handoff.kind) {
            FfiAetherRezumeKind.URL,
            FfiAetherRezumeKind.MEDIA_TIMESTAMP,
            -> {
                val safeUrl = validateHttpUrlSafe(handoff.payload) ?: return
                _incomingRezume.value = handoff.copy(
                    title = safeTitle,
                    payload = safeUrl,
                    sourceDevice = safeSource,
                )
            }

            FfiAetherRezumeKind.TEXT_NOTE -> {
                val note = handoff.payload
                if (note.isBlank() || note.indexOf('\u0000') >= 0) return
                val sourceLabel = safeSource.ifBlank { hostLabel }
                val activeSync = synchronized(sinkLock) { clipboardSync }
                if (activeSync != null) {
                    activeSync.applyRemoteClipboard(note, sourceDevice = sourceLabel)
                } else {
                    val ctx = appContext ?: defaultAppContext
                    if (ctx != null) {
                        Handler(Looper.getMainLooper()).post {
                            if (closed.get()) return@post
                            try {
                                val mgr = ctx.getSystemService(ClipboardManager::class.java)
                                mgr?.setPrimaryClip(ClipData.newPlainText("Velox ReZume", note))
                            } catch (_: RuntimeException) {
                                // Best-effort clipboard copy when Activity is not focused.
                            }
                        }
                    }
                    ClipboardHistoryStore.record(
                        text = note,
                        fromRemote = true,
                        sourceDevice = sourceLabel,
                    )
                }
                postTransferNotice(trf("Nota ReZume copiata da %s", sourceLabel))
            }

            FfiAetherRezumeKind.FILE_PATH -> {
                // Intentionally ignored on Android (never open arbitrary local file paths remotely).
            }
        }
    }

    private fun handleIncomingNotificationV2(notification: FfiAetherNotificationBridge) {
        if (closed.get()) return
        if (::welcome.isInitialized && welcome.hostPlatform == FfiPlatform.ANDROID) return
        val ctx = appContext ?: defaultAppContext ?: return
        if (!VeloxPrefs.isNotificationBridgeEnabled(ctx)) return
        if (notification.action != FfiAetherNotificationAction.DISMISSED &&
            notification.action != FfiAetherNotificationAction.QUICK_REPLY
        ) {
            return
        }
        sessionScope.launch {
            if (closed.get()) return@launch
            VeloxNotificationBridgeBus.handleRemoteAction(notification)
        }
    }

    private fun syncNotificationBridgeRegistration() {
        if (closed.get() || !::welcome.isInitialized || welcome.hostPlatform == FfiPlatform.ANDROID) {
            detachNotificationBridge()
            return
        }
        val ctx = appContext ?: defaultAppContext
        if (ctx != null && VeloxPrefs.isNotificationBridgeEnabled(ctx)) {
            val sink = VeloxNotificationBridgeBus.BridgeSink { notif ->
                sendNotificationV2(notif)
            }
            notificationBridgeSink = sink
            VeloxNotificationBridgeBus.registerSession(sessionId, sink)
        } else {
            detachNotificationBridge()
        }
    }

    private fun detachNotificationBridge() {
        notificationBridgeSink = null
        VeloxNotificationBridgeBus.unregisterSession(sessionId)
    }

    private fun extractUrlTitleFallback(validUrl: String): String = try {
        validUrl.toUri().host?.removePrefix("www.")?.takeIf { it.isNotBlank() } ?: validUrl
    } catch (_: RuntimeException) {
        validUrl
    }

    private fun handleIncomingClipboardV2(payload: FfiAetherClipboard) {
        if (closed.get() || payload.sensitiveRedacted) return
        val text = payload.contentUtf8
        if (text.isBlank() || text.indexOf('\u0000') >= 0) return
        val source = payload.sourceDevice.trim().ifBlank { null }
        val activeSync = synchronized(sinkLock) { clipboardSync }
        if (activeSync != null) {
            activeSync.applyRemoteClipboard(text, sourceDevice = source)
        } else {
            ClipboardHistoryStore.record(
                text = text,
                fromRemote = true,
                sourceDevice = source,
            )
        }
    }

    private fun applyIncomingMediaControlV2(control: FfiAetherMediaControl) {
        synchronized(hostVolumeLock) {
            if (closed.get()) return
            val prev = _hostMediaState.value
            val nowMs = SystemClock.elapsedRealtime()
            val localVolumeInFlight = mediaV2VolumeSendRunning ||
                pendingMediaV2Volume != null ||
                volumeSendRunning ||
                pendingHostVolume != null ||
                nowMs < localVolumeGraceUntilMs
            val nextVol = if (localVolumeInFlight) {
                prev.volumePercent
            } else {
                control.volumePercent
                    ?.toInt()
                    ?.takeIf { it in 0..100 }
                    ?: prev.volumePercent
            }
            val nextMuted = if (localVolumeInFlight) {
                prev.muted
            } else {
                control.muted ?: prev.muted
            }
            val pb = control.playbackState
            val nextIsPlaying: Boolean
            val nextTitle: String
            val nextArtist: String
            if (pb != null) {
                nextIsPlaying = pb.isPlaying
                nextTitle = sanitizeSingleLineMeta(pb.title)
                nextArtist = sanitizeSingleLineMeta(pb.artist)
            } else if (control.command == null) {
                // Authoritative host state snapshot with no active media session clears Now Playing.
                nextIsPlaying = false
                nextTitle = ""
                nextArtist = ""
            } else {
                nextIsPlaying = prev.isPlaying
                nextTitle = prev.title
                nextArtist = prev.artist
            }
            _hostMediaState.value = HostMediaState(
                volumePercent = nextVol,
                muted = nextMuted,
                isPlaying = nextIsPlaying,
                title = nextTitle,
                artist = nextArtist,
                hasLiveSync = true,
            )
            _hostVolumePercent.value = nextVol
            _hostVolumeMuted.value = nextMuted
        }
    }

    private fun sanitizeSingleLineMeta(raw: String): String {
        if (raw.isBlank()) return ""
        val sb = StringBuilder(minOf(raw.length, MAX_MEDIA_META_CHARS))
        var pendingSpace = false
        var i = 0
        val len = raw.length
        while (i < len) {
            val cp = Character.codePointAt(raw, i)
            val charCount = Character.charCount(cp)
            i += charCount
            if (cp == 0x00AD ||
                cp == 0x061C ||
                cp in 0x200B..0x200F ||
                cp in 0x202A..0x202E ||
                cp in 0x2060..0x2069 ||
                cp == 0xFEFF
            ) {
                continue
            }
            if (cp == '\r'.code || cp == '\n'.code || cp == '\t'.code || Character.isWhitespace(cp)) {
                if (sb.isNotEmpty()) pendingSpace = true
                continue
            }
            val cpType = Character.getType(cp)
            if (Character.isISOControl(cp) ||
                cpType == Character.CONTROL.toInt() ||
                cpType == Character.SURROGATE.toInt()
            ) {
                continue
            }
            val needed = (if (pendingSpace) 1 else 0) + charCount
            if (sb.length + needed > MAX_MEDIA_META_CHARS) break
            if (pendingSpace) {
                sb.append(' ')
                pendingSpace = false
            }
            sb.appendCodePoint(cp)
        }
        return sb.toString().trim()
    }

    private fun appendLaserPing(xNorm: Int, yNorm: Int, colorIdx: Int) {
        if (closed.get()) return
        val nowMs = SystemClock.elapsedRealtime()
        val entry = ActiveLaserPing(
            id = laserPingIdGen.getAndIncrement(),
            xNorm = xNorm.coerceIn(0, 65_535),
            yNorm = yNorm.coerceIn(0, 65_535),
            colorIdx = colorIdx.coerceIn(0, MAX_LASER_COLOR_IDX),
            createdAtMs = nowMs,
        )
        synchronized(laserPingLock) {
            if (closed.get()) return
            val kept = _laserPings.value.filter { nowMs - it.createdAtMs <= LASER_PING_TTL_MS }
            _laserPings.value = (kept + entry).takeLast(MAX_ACTIVE_LASER_PINGS)
            if (laserPingPruneJob?.isActive != true) {
                laserPingPruneJob = sessionScope.launch { runLaserPingPruneLoop() }
            }
        }
    }

    private suspend fun runLaserPingPruneLoop() {
        while (true) {
            val waitMs = synchronized(laserPingLock) {
                if (closed.get()) {
                    _laserPings.value = emptyList()
                    laserPingPruneJob = null
                    return
                }
                val nowMs = SystemClock.elapsedRealtime()
                val current = _laserPings.value
                val kept = current.filter { nowMs - it.createdAtMs <= LASER_PING_TTL_MS }
                if (kept.size != current.size) {
                    _laserPings.value = kept
                }
                val oldest = kept.minOfOrNull { it.createdAtMs }
                if (oldest == null) {
                    laserPingPruneJob = null
                    return
                }
                ((oldest + LASER_PING_PRUNE_DELAY_MS) - nowMs).coerceAtLeast(LASER_PING_MIN_WAIT_MS)
            }
            delay(waitMs)
        }
    }

    private fun isExplicitOrAuthDisconnectReason(reason: String): Boolean {
        val lower = reason.lowercase(Locale.ROOT)
        return NON_NETWORK_DROP_REASON_TOKENS.any { token -> lower.contains(token) }
    }

    /**
     * Attaches or clears the native [GamepadRumbleCallback] delivering host force-feedback packets.
     */
    fun setGamepadRumbleCallback(callback: GamepadRumbleCallback?) {
        synchronized(sinkLock) {
            gamepadRumbleCallback = if (closed.get()) null else callback
        }
        if (!::handle.isInitialized) return
        try {
            handle.setGamepadRumbleCallback(if (closed.get()) null else callback)
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        }
    }

    /**
     * Encodes and sends a single 20 ms 48 kHz mono PCM frame (`1920` bytes) via Opus over QUIC.
     */
    fun sendMicPcm(pcmI16Le: ByteArray) {
        if (closed.get() || !_micEnabled.value || !::handle.isInitialized) return
        if (pcmI16Le.size != MicCapture.FRAME_BYTES) return
        try {
            handle.sendMicPcm(pcmI16Le)
        } catch (_: FfiException) {
            // Best-effort mic datagram send.
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        }
    }

    /**
     * Starts bidirectional microphone capture (opt-in only, requires granted `RECORD_AUDIO`).
     */
    fun startMicCapture(context: Context): Boolean = synchronized(micLock) {
        if (closed.get() || _disconnectReason.value != null || !::handle.isInitialized) {
            _micEnabled.value = false
            return false
        }
        val existing = micCapture
        if (existing != null && existing.isRunning) {
            _micEnabled.value = true
            return true
        }
        val capture = MicCapture(
            onPcmFrame = { pcm -> sendMicPcm(pcm) },
            onStoppedUnexpectedly = {
                _micEnabled.value = false
                postTransferNotice(tr("Microfono interrotto"))
            },
        )
        _micEnabled.value = true
        val started = capture.start(context)
        if (!started) {
            _micEnabled.value = false
            micCapture = null
            postTransferNotice(tr("Impossibile avviare il microfono"))
            return false
        }
        micCapture = capture
        postTransferNotice(tr("Microfono attivo"))
        true
    }

    /**
     * Immediately stops and releases [MicCapture]. Idempotent and privacy-safe.
     */
    fun stopMicCapture(notifyUser: Boolean = false) {
        val wasEnabled: Boolean
        synchronized(micLock) {
            wasEnabled = _micEnabled.value
            _micEnabled.value = false
            val captureToStop = micCapture
            micCapture = null
            captureToStop?.stop()
        }
        if (notifyUser && wasEnabled && !closed.get()) {
            postTransferNotice(tr("Microfono disattivato"))
        }
    }

    private fun silenceAndDetachRumbleCallback() {
        val prevCallback = synchronized(sinkLock) {
            val current = gamepadRumbleCallback
            gamepadRumbleCallback = null
            current
        }
        silenceRumbleCallbackForAllSlots(prevCallback)
        if (::handle.isInitialized) {
            try {
                handle.setGamepadRumbleCallback(null)
            } catch (_: IllegalStateException) {
                // Already destroyed.
            }
        }
    }

    private fun silenceRumbleCallbackForAllSlots(callback: GamepadRumbleCallback?) {
        if (callback == null) return
        for (idx in 0 until MAX_GAMEPAD_SLOTS) {
            try {
                callback.onGamepadRumble(
                    FfiGamepadRumble(
                        controllerIdx = idx.toUByte(),
                        largeMotor = 0u,
                        smallMotor = 0u,
                    ),
                )
            } catch (_: RuntimeException) {
                // Best-effort rumble stop on disconnect/close.
            }
        }
    }

    private fun startTelemetryPolling() {
        sessionScope.launch {
            // Quick initial fetch so multi-monitor list & telemetry appear promptly on join.
            pollHostStateOnce()
            delay(INITIAL_TELEMETRY_POLL_DELAY_MS)
            while (isActive && !closed.get()) {
                pollHostStateOnce()
                delay(TELEMETRY_POLL_INTERVAL_MS)
            }
        }
        // Push live Android device telemetry (battery, charging, network kind, QUIC RTT)
        // on connect and every 15s strictly while this session is active.
        sessionScope.launch {
            while (isActive && !closed.get() && _disconnectReason.value == null) {
                sendLocalAndroidTelemetryV2Once()
                delay(ANDROID_TELEMETRY_V2_INTERVAL_MS)
            }
        }
    }

    private fun sendLocalAndroidTelemetryV2Once() {
        if (closed.get() || _disconnectReason.value != null || !::handle.isInitialized) return
        val ctx = appContext ?: defaultAppContext
        val (batteryPct, charging) = if (ctx != null) {
            readAndroidBatterySnapshot(ctx)
        } else {
            null to false
        }
        val netKind = detectAndroidNetworkKind(ctx)
        val liveRtt = getCurrentRttMsSafe()
        _currentRttMs.value = liveRtt
        val payload = FfiAetherDeviceTelemetry(
            batteryPct = batteryPct?.coerceIn(0, 100)?.toUByte(),
            charging = charging,
            rttMs = liveRtt.takeIf { it > 0 }?.coerceAtMost(UShort.MAX_VALUE.toInt())?.toUShort(),
            networkKind = netKind,
            cpuPct = null,
            gpuPct = null,
            wolCapable = false,
        )
        try {
            handle.sendTelemetryV2(payload)
        } catch (_: FfiException) {
            // Best-effort telemetry push; host may be legacy or closing.
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        } catch (_: LinkageError) {
            // Native library mismatch.
        }
    }

    private fun readAndroidBatterySnapshot(context: Context): Pair<Int?, Boolean> {
        val appCtx = context.applicationContext ?: context
        var pct: Int? = null
        var charging = false
        try {
            val intent = appCtx.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
            if (intent != null) {
                val level = intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
                val scale = intent.getIntExtra(BatteryManager.EXTRA_SCALE, -1)
                if (level >= 0 && scale > 0) {
                    pct = ((level * 100) / scale).coerceIn(0, 100)
                }
                val status = intent.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
                val plugged = intent.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0)
                charging = status == BatteryManager.BATTERY_STATUS_CHARGING ||
                    status == BatteryManager.BATTERY_STATUS_FULL ||
                    plugged != 0
            }
        } catch (_: RuntimeException) {
            // Best-effort sticky battery intent read.
        }
        if (pct == null) {
            try {
                val bm = appCtx.getSystemService(BatteryManager::class.java)
                if (bm != null) {
                    val cap = bm.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY)
                    if (cap in 0..100) {
                        pct = cap
                    }
                    if (!charging && bm.isCharging) {
                        charging = true
                    }
                }
            } catch (_: RuntimeException) {
                // Best-effort BatteryManager fallback.
            }
        }
        return pct to charging
    }

    private fun detectAndroidNetworkKind(context: Context?): FfiAetherNetworkKind {
        if (isRelayedSession) return FfiAetherNetworkKind.RELAY
        val hostIp = hostLabel.substringBeforeLast(':').trim().trimStart('[').trimEnd(']')
        if (isTailscaleCgnatHost(hostIp)) {
            return FfiAetherNetworkKind.TAILSCALE
        }
        val appCtx = context?.applicationContext ?: context ?: return FfiAetherNetworkKind.UNKNOWN
        return try {
            val cm = appCtx.getSystemService(ConnectivityManager::class.java)
                ?: return FfiAetherNetworkKind.UNKNOWN
            val caps = cm.getNetworkCapabilities(cm.activeNetwork)
                ?: return FfiAetherNetworkKind.UNKNOWN
            when {
                caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN) -> FfiAetherNetworkKind.TAILSCALE
                caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) -> FfiAetherNetworkKind.LAN
                caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> FfiAetherNetworkKind.WIFI
                caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> FfiAetherNetworkKind.CELLULAR
                else -> FfiAetherNetworkKind.UNKNOWN
            }
        } catch (_: SecurityException) {
            FfiAetherNetworkKind.UNKNOWN
        } catch (_: RuntimeException) {
            FfiAetherNetworkKind.UNKNOWN
        }
    }

    private fun isTailscaleCgnatHost(ip: String): Boolean {
        val parts = ip.split('.')
        if (parts.size != 4) return false
        val b0 = parts[0].toIntOrNull() ?: return false
        val b1 = parts[1].toIntOrNull() ?: return false
        return b0 == 100 && b1 in 64..127
    }

    private fun pollHostStateOnce() {
        if (closed.get() || !::handle.isInitialized) return
        try {
            val currentDisplays = handle.getDisplays()
            if (currentDisplays != _displays.value) {
                _displays.value = currentDisplays
            }
            val hostActive = handle.getActiveDisplay().toInt()
            val elapsedSinceSwitch = SystemClock.elapsedRealtime() - lastDisplaySwitchMs.get()
            if (hostActive == _activeDisplayIndex.value || elapsedSinceSwitch >= DISPLAY_SWITCH_SETTLE_MS) {
                if (hostActive != _activeDisplayIndex.value) {
                    _activeDisplayIndex.value = hostActive
                }
            }
            val telemetry = handle.getHostTelemetry()
            val hasTelemetry = telemetry.captureUs > 0u ||
                telemetry.encodeUs > 0u ||
                telemetry.displayCount > 0u ||
                telemetry.zeroCopy ||
                telemetry.fecActive
            if (hasTelemetry) {
                _hostTelemetry.value = telemetry
            }
            val liveRtt = getCurrentRttMsSafe()
            if (liveRtt != _currentRttMs.value) {
                _currentRttMs.value = liveRtt
            }
            if (!transferOpActive.get()) {
                val transferStatus = handle.getFileTransferStatus()
                if (transferStatus.active) {
                    _fileTransferStatus.value = transferStatus
                    ensureInboundTransferPolling(transferStatus.transferId)
                } else if (transferStatus.finished &&
                    transferStatus.transferId != 0uL &&
                    transferStatus.transferId != _fileTransferStatus.value.transferId
                ) {
                    _fileTransferStatus.value = transferStatus
                }
            }
        } catch (_: IllegalStateException) {
            // Handle already destroyed.
        } catch (_: FfiException) {
            // Best-effort telemetry poll.
        }
        val decMs = decoder?.decodeMs ?: 0f
        if (decMs.isFinite() && decMs >= 0f) {
            _decodeMs.value = decMs
        }
    }

    private fun ensureInboundTransferPolling(transferId: ULong) {
        if (inboundPollJob?.isActive == true) return
        inboundPollJob = sessionScope.launch {
            while (isActive && !closed.get() && !transferOpActive.get()) {
                val st = readNativeTransferStatus() ?: break
                _fileTransferStatus.value = st
                if (!st.active || st.finished || (transferId != 0uL && st.transferId != transferId)) {
                    break
                }
                delay(TRANSFER_POLL_INTERVAL_MS)
            }
            readNativeTransferStatus()?.let { finalStatus ->
                if (!transferOpActive.get()) {
                    _fileTransferStatus.value = finalStatus
                }
            }
        }
    }

    private suspend fun pollTransferUntilDone(transferId: ULong) {
        var latest: FfiFileTransferStatus? = null
        while (!closed.get()) {
            val st = readNativeTransferStatus() ?: break
            latest = st
            _fileTransferStatus.value = st
            val matched = st.transferId == transferId
            if (matched && (st.finished || !st.active)) {
                break
            }
            if (!matched && st.transferId != 0uL && !st.active && st.finished) {
                break
            }
            delay(TRANSFER_POLL_INTERVAL_MS)
        }
        // Final snapshot after loop termination to guarantee terminal state is published.
        val finalSnapshot = readNativeTransferStatus() ?: latest
        if (finalSnapshot != null) {
            _fileTransferStatus.value = finalSnapshot
            if (finalSnapshot.finished && finalSnapshot.success && finalSnapshot.isUpload) {
                val count = finalSnapshot.filesDone.toInt().coerceAtLeast(0)
                val suffix = if (count == 1) tr("1 file") else trf("%d file", count)
                postTransferNotice(trf("Inviato %s (%s)", finalSnapshot.rootName, suffix))
            } else if (finalSnapshot.finished && !finalSnapshot.success) {
                val err = finalSnapshot.error?.trim().orEmpty()
                if (err.isNotEmpty()) {
                    postTransferNotice(trf("Trasferimento fallito: %s", err))
                }
            }
        }
    }

    private fun refreshTransferStatusSnapshot() {
        if (closed.get() || !::handle.isInitialized) return
        sessionScope.launch {
            readNativeTransferStatus()?.let { st ->
                if (st.transferId != 0uL || !transferOpActive.get()) {
                    _fileTransferStatus.value = st
                }
            }
        }
    }

    private fun readNativeTransferStatus(): FfiFileTransferStatus? {
        if (closed.get() || !::handle.isInitialized) return null
        return try {
            handle.getFileTransferStatus()
        } catch (_: IllegalStateException) {
            null
        }
    }

    private fun ensureReceiveDirLocked(ctx: Context): File {
        receiveDir?.let { existing ->
            if (existing.isDirectory) return existing
        }
        val resolved = FileSyncStorage.resolveReceiveDir(ctx)
        receiveDir = resolved
        return resolved
    }

    private fun setActiveStageDir(dir: File?) {
        synchronized(stageLock) {
            activeStageDir = dir
        }
    }

    private fun clearAndDeleteStageDir(dir: File?) {
        synchronized(stageLock) {
            if (activeStageDir === dir) {
                activeStageDir = null
            }
        }
        dir?.deleteRecursively()
    }

    private fun postTransferNotice(message: String) {
        val clean = message.trim()
        if (clean.isEmpty()) return
        _transferNotice.value = clean
        noticeDismissJob?.cancel()
        noticeDismissJob = sessionScope.launch {
            delay(NOTICE_AUTO_DISMISS_MS)
            if (_transferNotice.value == clean) {
                _transferNotice.value = null
            }
        }
    }

    private fun emitCancelledStatus(rootName: String) {
        _fileTransferStatus.value = FfiFileTransferStatus(
            active = false,
            transferId = 0uL,
            isUpload = true,
            rootName = rootName,
            currentFile = "",
            filesDone = 0u,
            totalFiles = 0u,
            bytesDone = 0uL,
            totalBytes = 0uL,
            bytesPerSec = 0uL,
            excludedDirs = 0u,
            finished = true,
            success = false,
            savedPath = null,
            error = tr("Trasferimento annullato"),
        )
        postTransferNotice(tr("Trasferimento annullato"))
    }

    private fun emitErrorStatus(rootName: String, message: String, isUpload: Boolean = true) {
        val clean = message.trim().ifEmpty { tr("Errore trasferimento") }
        _fileTransferStatus.value = FfiFileTransferStatus(
            active = false,
            transferId = 0uL,
            isUpload = isUpload,
            rootName = rootName,
            currentFile = "",
            filesDone = 0u,
            totalFiles = 0u,
            bytesDone = 0uL,
            totalBytes = 0uL,
            bytesPerSec = 0uL,
            excludedDirs = 0u,
            finished = true,
            success = false,
            savedPath = null,
            error = clean,
        )
        postTransferNotice(clean)
    }

    private fun stagingStatus(
        rootName: String,
        currentFile: String,
        filesDone: Int = 0,
        totalFiles: Int = 0,
        bytesDone: Long = 0L,
        totalBytes: Long = 0L,
        excludedDirs: Int = 0,
    ): FfiFileTransferStatus = FfiFileTransferStatus(
        active = true,
        transferId = 0uL,
        isUpload = true,
        rootName = rootName,
        currentFile = currentFile,
        filesDone = filesDone.coerceAtLeast(0).toUInt(),
        totalFiles = totalFiles.coerceAtLeast(0).toUInt(),
        bytesDone = bytesDone.coerceAtLeast(0L).toULong(),
        totalBytes = totalBytes.coerceAtLeast(0L).toULong(),
        bytesPerSec = 0uL,
        excludedDirs = excludedDirs.coerceAtLeast(0).toUInt(),
        finished = false,
        success = false,
        savedPath = null,
        error = null,
    )

    private fun queryDisplayName(context: Context, uri: Uri): String? = try {
        context.contentResolver.query(
            uri,
            arrayOf(OpenableColumns.DISPLAY_NAME),
            null,
            null,
            null,
        )?.use { cursor ->
            if (cursor.moveToFirst()) {
                val idx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (idx >= 0) cursor.getString(idx) else null
            } else {
                null
            }
        }
    } catch (_: SecurityException) {
        null
    } catch (_: IllegalArgumentException) {
        null
    }

    private fun queryDocumentDisplayName(context: Context, documentUri: Uri): String? = try {
        context.contentResolver.query(
            documentUri,
            arrayOf(DocumentsContract.Document.COLUMN_DISPLAY_NAME),
            null,
            null,
            null,
        )?.use { cursor ->
            if (cursor.moveToFirst()) {
                val idx = cursor.getColumnIndex(DocumentsContract.Document.COLUMN_DISPLAY_NAME)
                if (idx >= 0) cursor.getString(idx) else null
            } else {
                null
            }
        }
    } catch (_: SecurityException) {
        null
    } catch (_: IllegalArgumentException) {
        null
    }

    private fun copyUriToFile(
        resolver: android.content.ContentResolver,
        uri: Uri,
        destFile: File,
        label: String,
    ): CopyOutcome {
        if (closed.get() || stagingCancelled.get()) {
            return CopyOutcome.Cancelled
        }
        return try {
            val input = resolver.openInputStream(uri)
                ?: return CopyOutcome.Error(trf("Impossibile aprire '%s'", label))
            input.use { src ->
                destFile.outputStream().use { dst ->
                    val buf = ByteArray(COPY_BUFFER_BYTES)
                    var total = 0L
                    while (true) {
                        if (closed.get() || stagingCancelled.get()) {
                            destFile.delete()
                            return CopyOutcome.Cancelled
                        }
                        val read = src.read(buf)
                        if (read < 0) break
                        if (read > 0) {
                            dst.write(buf, 0, read)
                            total += read
                        }
                    }
                    CopyOutcome.Ok(total)
                }
            }
        } catch (_: SecurityException) {
            destFile.delete()
            CopyOutcome.Error(trf("Permesso negato durante la lettura di '%s'", label))
        } catch (e: IOException) {
            destFile.delete()
            val detail = e.message?.trim().orEmpty()
            CopyOutcome.Error(
                if (detail.isNotEmpty()) {
                    trf("Errore I/O su '%s': %s", label, detail)
                } else {
                    trf("Errore I/O durante la lettura di '%s'", label)
                },
            )
        } catch (_: IllegalArgumentException) {
            destFile.delete()
            CopyOutcome.Error(trf("Percorso non valido per '%s'", label))
        }
    }

    private fun formatFfiError(e: FfiException): String {
        val raw = (e as Throwable).message?.trim().orEmpty()
        return raw.removePrefix("detail=").removePrefix("message=").ifBlank { tr("Errore trasferimento FFI") }
    }

    /**
     * Releases media sinks, cancels active file transfers, cleans temporary staging folders,
     * and closes the native QUIC session cleanly. Idempotent.
     */
    fun closeSession() {
        intentionalDisconnect.set(true)
        _lastDisconnectWasNetworkDrop.value = false
        _cursorShape.value = null
        synchronized(laserPingLock) {
            _laserPings.value = emptyList()
            laserPingPruneJob?.cancel()
            laserPingPruneJob = null
        }
        val firstClose: Boolean
        val decoderToRelease: HardwareDecoder?
        val audioToRelease: AudioPlayer?
        val clipToStop: ClipboardSync?
        val rumbleToSilence: GamepadRumbleCallback?
        val phoneActionsToDispose: PhoneQuickActionsBridge?
        val phoneDataToDispose: PhoneDataBridge?
        synchronized(sinkLock) {
            firstClose = closed.compareAndSet(false, true)
            decoderToRelease = decoder
            audioToRelease = audioPlayer
            clipToStop = clipboardSync
            rumbleToSilence = gamepadRumbleCallback
            phoneActionsToDispose = phoneQuickActionsBridge
            phoneDataToDispose = phoneDataBridge
            decoder = null
            audioPlayer = null
            clipboardSync = null
            gamepadRumbleCallback = null
            phoneQuickActionsBridge = null
            phoneDataBridge = null
        }
        phoneActionsToDispose?.dispose()
        phoneDataToDispose?.dispose()
        PendingRemoteCaptureBridge.clearIfOwner(sessionId)
        stopMicCapture()
        _privacyModeEnabled.value = false
        synchronized(hostVolumeLock) {
            pendingHostVolume = null
            pendingMediaV2Volume = null
            localVolumeGraceUntilMs = 0L
            _hostMediaState.value = HostMediaState()
            _hostVolumePercent.value = 50
            _hostVolumeMuted.value = false
        }
        _latestFileTransferV2.value = null
        _incomingRezume.value = null
        _hostDeviceTelemetry.value = null
        _currentRttMs.value = 0
        detachNotificationBridge()
        synchronized(muteLock) {
            audioMutedBeforeVideoLess = null
            _remoteInputMode.value = FfiAetherRemoteInputMode.FULL_STREAM
        }
        stagingCancelled.set(true)
        sessionScope.cancel()
        val stageToDelete = synchronized(stageLock) {
            val captured = activeStageDir
            activeStageDir = null
            captured
        }
        stageToDelete?.deleteRecursively()
        silenceRumbleCallbackForAllSlots(rumbleToSilence)
        decoderToRelease?.release()
        audioToRelease?.release()
        clipToStop?.stop()
        if (!firstClose) return
        clearSessionRuntimeState()
        if (::handle.isInitialized) {
            try {
                handle.setCursorShapeCallback(null)
            } catch (_: IllegalStateException) {
                // Already closed.
            } catch (_: LinkageError) {
                // Native library mismatch.
            }
            try {
                handle.setLaserPingCallback(null)
            } catch (_: IllegalStateException) {
                // Already closed.
            } catch (_: LinkageError) {
                // Native library mismatch.
            }
            try {
                handle.setClipboardV2Callback(null)
            } catch (_: IllegalStateException) {
                // Already closed.
            } catch (_: LinkageError) {
                // Native library mismatch.
            }
            try {
                handle.setMediaControlV2Callback(null)
            } catch (_: IllegalStateException) {
                // Already closed.
            } catch (_: LinkageError) {
                // Native library mismatch.
            }
            try {
                handle.setFileTransferV2Callback(null)
            } catch (_: IllegalStateException) {
                // Already closed.
            } catch (_: LinkageError) {
                // Native library mismatch.
            }
            try {
                handle.setTelemetryV2Callback(null)
            } catch (_: IllegalStateException) {
                // Already closed.
            } catch (_: LinkageError) {
                // Native library mismatch.
            }
            try {
                handle.setRemoteInputV2Callback(null)
            } catch (_: IllegalStateException) {
                // Already closed.
            } catch (_: LinkageError) {
                // Native library mismatch.
            }
            try {
                handle.setRezumeV2Callback(null)
            } catch (_: IllegalStateException) {
                // Already closed.
            } catch (_: LinkageError) {
                // Native library mismatch.
            }
            try {
                handle.setNotificationV2Callback(null)
            } catch (_: IllegalStateException) {
                // Already closed.
            } catch (_: LinkageError) {
                // Native library mismatch.
            }
            try {
                handle.setDropV2Callback(null)
            } catch (_: IllegalStateException) {
                // Already closed.
            } catch (_: LinkageError) {
                // Native library mismatch.
            }
            try {
                handle.setPhoneControlV2Callback(null)
            } catch (_: IllegalStateException) {
                // Already closed.
            } catch (_: LinkageError) {
                // Native library mismatch.
            }
            try {
                handle.setPhoneDataV2Callback(null)
            } catch (_: IllegalStateException) {
                // Already closed.
            } catch (_: LinkageError) {
                // Native library mismatch.
            }
            try {
                handle.setHostWolInfoCallback(null)
            } catch (_: IllegalStateException) {
                // Already closed.
            } catch (_: LinkageError) {
                // Native library mismatch.
            }
            try {
                handle.setCompanionV3Callback(null)
            } catch (_: IllegalStateException) {
                // Already closed.
            } catch (_: LinkageError) {
                // Native library mismatch.
            }
            try {
                handle.setGamepadRumbleCallback(null)
            } catch (_: IllegalStateException) {
                // Already closed.
            }
            try {
                handle.cancelFileTransfer()
            } catch (_: IllegalStateException) {
                // Already closed.
            }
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

    private fun clearSessionRuntimeState() {
        val phoneActionsToDispose: PhoneQuickActionsBridge?
        val phoneDataToDispose: PhoneDataBridge?
        val companionV3ToDispose: PhoneCompanionV3Bridge?
        synchronized(sinkLock) {
            phoneActionsToDispose = phoneQuickActionsBridge
            phoneQuickActionsBridge = null
            phoneDataToDispose = phoneDataBridge
            phoneDataBridge = null
            companionV3ToDispose = phoneCompanionV3Bridge
            phoneCompanionV3Bridge = null
        }
        phoneActionsToDispose?.dispose()
        phoneDataToDispose?.dispose()
        companionV3ToDispose?.shutdown()
        if (currentSessionRef?.get() === this) {
            currentSessionRef = null
        }
        PendingRemoteCaptureBridge.clearIfOwner(sessionId)
        val ctx = appContext ?: defaultAppContext
        val clearedTile = VeloxTileBridge.clearActiveSessionIfOwner(
            sessionId = sessionId,
            hostLabel = hostLabel,
            context = ctx,
        )
        if (clearedTile || !VeloxTileBridge.hasActiveSession()) {
            ClipboardHistoryStore.clear()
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
        /** Sentinel matching `velox_core::protocol::HOST_VOLUME_KEEP_LEVEL` (toggle mute without altering volume scalar). */
        const val HOST_VOLUME_KEEP_LEVEL = 255
        private const val MAX_GAMEPAD_SLOTS = 4
        private const val KEYFRAME_REQUEST_COOLDOWN_MS = 500L
        private const val INITIAL_TELEMETRY_POLL_DELAY_MS = 250L
        private const val TELEMETRY_POLL_INTERVAL_MS = 1_000L
        private const val ANDROID_TELEMETRY_V2_INTERVAL_MS = 15_000L
        private const val TRANSFER_POLL_INTERVAL_MS = 200L
        private const val DISPLAY_SWITCH_SETTLE_MS = 1_500L
        private const val NOTICE_AUTO_DISMISS_MS = 3_600L
        private const val COPY_BUFFER_BYTES = 64 * 1024
        private const val MAX_STAGED_FILES = 100_000
        private const val MAX_STAGED_TOTAL_BYTES = 16L * 1024L * 1024L * 1024L
        private const val MAX_DIRECT_CLIPBOARD_CHARS = 2_097_152
        private const val MAX_DIRECT_CLIPBOARD_UTF8_BYTES = 2_097_152
        private const val MAX_CLIPBOARD_V2_UTF8_BYTES = 65_536
        private const val MAX_REZUME_TITLE_BYTES = 160
        private const val MAX_REZUME_PAYLOAD_BYTES = 2_048
        private const val MAX_DROP_TEXT_BYTES = 16_384
        private const val MAX_DROP_FILE_NAME_BYTES = 255
        private val AETHER_SCHEMA_VERSION_V1: UByte = 1u
        private const val MAX_AETHER_SOURCE_DEVICE_BYTES = 64
        private const val REZUME_V2_PROBE_WINDOW_MS = 1_500L
        private const val MAX_MEDIA_META_CHARS = 128
        private const val LOCAL_VOLUME_GRACE_MS = 350L
        private const val LEGACY_EXTRA_IS_SENSITIVE = "android.content.extra.IS_SENSITIVE"
        private const val UINT32_MODULO_US = 1L shl 32
        private const val WRAP_THRESHOLD_US = 1L shl 31
        private const val LASER_PING_TTL_MS = 1_900L
        private const val LASER_PING_PRUNE_DELAY_MS = 1_950L
        private const val LASER_PING_MIN_WAIT_MS = 50L
        private const val MAX_ACTIVE_LASER_PINGS = 16
        private const val MAX_LASER_COLOR_IDX = 7
        private val NON_NETWORK_DROP_REASON_TOKENS = listOf(
            "rifiutat",
            "kick",
            "espuls",
            "auth",
            "pin",
            "bloccat",
            "rejected",
            "kicked",
            "unauthorized",
            "denied",
            "invalid",
            "banned",
            "rate limit",
            "too many failed",
            "certificate",
            "fingerprint",
            "approval timed out",
            "another approval prompt",
            "host paused",
            "host shutdown",
            "host client limit reached",
            "no active user session",
            "approvazione richiesta sul telefono",
            "replaced by new session",
            "protocol mismatch",
            "condivisione schermo non attiva",
            "disconnesso dall'host",
            "disconnected by host",
            "viewer closed",
            "client closed",
        )

        private val nextSessionId = AtomicLong(0L)

        @Volatile
        private var defaultAppContext: Context? = null

        @Volatile
        private var currentSessionRef: WeakReference<ActiveClientSession>? = null

        /**
         * Returns the live interactive or background Companion [ActiveClientSession] if open.
         */
        val currentOrCompanion: ActiveClientSession?
            get() = currentSessionRef?.get()
                ?.takeUnless { it.isClosed || it.disconnectReason.value != null }
                ?: CompanionSessionManager.currentSession()

        /**
         * Safely validates a candidate `http://` / `https://` URL using the core Rust validator.
         * Returns the normalized URL string if valid, or `null` otherwise (never throws).
         */
        fun validateHttpUrlSafe(raw: String?): String? {
            val trimmed = raw?.trim { it == ' ' }.orEmpty()
            if (trimmed.length < 10) return null
            if (!trimmed.startsWith("http://", ignoreCase = true) &&
                !trimmed.startsWith("https://", ignoreCase = true)
            ) {
                return null
            }
            return try {
                validateHttpUrlFfi(trimmed)
            } catch (_: LinkageError) {
                null
            } catch (_: RuntimeException) {
                null
            }
        }

        /**
         * Stores application context once on startup so `connect` / `connectViaSignaling` can
         * resolve and configure `setFileReceiveDir` synchronously without any fail-closed window.
         */
        fun configureAppContext(context: Context) {
            defaultAppContext = context.applicationContext ?: context
        }

        fun idleTransferStatus(): FfiFileTransferStatus = FfiFileTransferStatus(
            active = false,
            transferId = 0uL,
            isUpload = false,
            rootName = "",
            currentFile = "",
            filesDone = 0u,
            totalFiles = 0u,
            bytesDone = 0uL,
            totalBytes = 0uL,
            bytesPerSec = 0uL,
            excludedDirs = 0u,
            finished = false,
            success = false,
            savedPath = null,
            error = null,
        )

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
            FfiQualityProfile.ULTRA120 -> VideoProfileTarget(
                maxWidth = 2560,
                maxHeight = 1440,
                maxFps = 120,
            )
        }

        /**
         * Deterministically derives a 32-char hex `RLY1` session token from [secret] using Rust FFI.
         */
        fun deriveRelayTokenHexSafe(secret: String): String? {
            val trimmed = secret.trim()
            if (trimmed.isEmpty()) return null
            return try {
                deriveRelayTokenHexFfi(trimmed).trim().takeIf { it.length == 32 }
            } catch (_: LinkageError) {
                null
            } catch (_: RuntimeException) {
                null
            }
        }

        /**
         * Connects synchronously to a Velox host via an E2E-encrypted UDP Relay (`RLY1`).
         * Must be invoked off the main thread (`Dispatchers.IO`).
         */
        @Throws(FfiException::class)
        fun connectViaRelay(
            relayAddr: String,
            sessionTokenHex: String,
            certSha256: String?,
            pairingCode: String?,
            clientName: String,
            preferredCodec: FfiCodec,
            profile: FfiQualityProfile,
            hostLabel: String? = null,
            context: Context? = null,
        ): ActiveClientSession {
            val resolvedAppCtx = (context ?: defaultAppContext)?.applicationContext
            val preResolvedReceiveDir = resolvedAppCtx?.let { FileSyncStorage.resolveReceiveDir(it) }
            val cleanRelay = relayAddr.trim()
            val label = hostLabel?.trim()?.takeIf { it.isNotEmpty() } ?: cleanRelay
            val session = ActiveClientSession(
                hostLabel = label,
                initialProfile = profile,
                isRelayedSession = true,
                expectedPeerCertSha256 = certSha256,
            )
            val clientHandle = VeloxClientHandle.connectViaRelay(
                relayAddr = cleanRelay,
                sessionTokenHex = sessionTokenHex.trim(),
                certSha256 = certSha256?.trim()?.takeIf { it.isNotEmpty() },
                pairingCode = pairingCode?.trim()?.takeIf { it.isNotEmpty() },
                clientName = clientName.trim().ifEmpty { "Velox Android" },
                preferredCodec = preferredCodec,
                profile = profile,
                callback = session.callback,
            )
            return finalizeConnectedSession(
                session = session,
                clientHandle = clientHandle,
                target = profileTarget(profile),
                appCtx = resolvedAppCtx,
                preResolvedReceiveDir = preResolvedReceiveDir,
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
            context: Context? = null,
        ): ActiveClientSession {
            val resolvedAppCtx = (context ?: defaultAppContext)?.applicationContext
            val preResolvedReceiveDir = resolvedAppCtx?.let { FileSyncStorage.resolveReceiveDir(it) }
            val hostLabel = if (host.contains(':') && !host.startsWith('[')) {
                "[$host]:$port"
            } else {
                "$host:$port"
            }
            val session = ActiveClientSession(
                hostLabel = hostLabel,
                initialProfile = profile,
                expectedPeerCertSha256 = certSha256,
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
            return finalizeConnectedSession(
                session = session,
                clientHandle = clientHandle,
                target = profileTarget(profile),
                appCtx = resolvedAppCtx,
                preResolvedReceiveDir = preResolvedReceiveDir,
            )
        }

        /**
         * Connects synchronously to a Velox host using a pre-bound [VeloxPunchSocketHandle]
         * (STUN + UDP hole-punch + QUIC on the exact same NAT port pinhole).
         * Must be invoked off the main thread (`Dispatchers.IO`).
         */
        @Throws(FfiException::class)
        fun connectWithPunchSocket(
            punchSocket: VeloxPunchSocketHandle,
            host: String,
            port: Int,
            certSha256: String?,
            pairingCode: String?,
            clientName: String,
            preferredCodec: FfiCodec,
            profile: FfiQualityProfile,
            context: Context? = null,
        ): ActiveClientSession {
            val resolvedAppCtx = (context ?: defaultAppContext)?.applicationContext
            val preResolvedReceiveDir = resolvedAppCtx?.let { FileSyncStorage.resolveReceiveDir(it) }
            val hostLabel = if (host.contains(':') && !host.startsWith('[')) {
                "[$host]:$port"
            } else {
                "$host:$port"
            }
            val session = ActiveClientSession(
                hostLabel = hostLabel,
                initialProfile = profile,
                expectedPeerCertSha256 = certSha256,
            )
            val targetIsIpv6 = host.contains(':')
            val punchIsIpv6 = try {
                punchSocket.publicAddr().trim().startsWith('[')
            } catch (_: RuntimeException) {
                false
            }
            // Direct 0-hop IPv6 target with an IPv4 punchSocket binds a fresh IPv6 socket instead
            // of failing IP family validation on the pre-bound IPv4 NAT pinhole socket.
            val clientHandle = if (targetIsIpv6 && !punchIsIpv6) {
                VeloxClientHandle.connect(
                    host = host,
                    port = port.coerceIn(1, 65_535).toUShort(),
                    certSha256 = certSha256?.trim()?.takeIf { it.isNotEmpty() },
                    pairingCode = pairingCode?.trim()?.takeIf { it.isNotEmpty() },
                    clientName = clientName.trim().ifEmpty { "Velox Android" },
                    preferredCodec = preferredCodec,
                    profile = profile,
                    callback = session.callback,
                )
            } else {
                VeloxClientHandle.connectWithPunchSocket(
                    punchSocket = punchSocket,
                    host = host,
                    port = port.coerceIn(1, 65_535).toUShort(),
                    certSha256 = certSha256?.trim()?.takeIf { it.isNotEmpty() },
                    pairingCode = pairingCode?.trim()?.takeIf { it.isNotEmpty() },
                    clientName = clientName.trim().ifEmpty { "Velox Android" },
                    preferredCodec = preferredCodec,
                    profile = profile,
                    callback = session.callback,
                )
            }
            return finalizeConnectedSession(
                session = session,
                clientHandle = clientHandle,
                target = profileTarget(profile),
                appCtx = resolvedAppCtx,
                preResolvedReceiveDir = preResolvedReceiveDir,
            )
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
            context: Context? = null,
        ): ActiveClientSession {
            val resolvedAppCtx = (context ?: defaultAppContext)?.applicationContext
            val preResolvedReceiveDir = resolvedAppCtx?.let { FileSyncStorage.resolveReceiveDir(it) }
            val cleanTargetId = targetPeerId.trim()
            val cleanSignalingAddr = signalingAddr.trim()
            val session = ActiveClientSession(
                hostLabel = cleanTargetId.ifEmpty { cleanSignalingAddr },
                initialProfile = profile,
                expectedPeerCertSha256 = expectedCertSha256,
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
            return finalizeConnectedSession(
                session = session,
                clientHandle = clientHandle,
                target = profileTarget(profile),
                appCtx = resolvedAppCtx,
                preResolvedReceiveDir = preResolvedReceiveDir,
            )
        }

        private fun finalizeConnectedSession(
            session: ActiveClientSession,
            clientHandle: VeloxClientHandle,
            target: VideoProfileTarget,
            appCtx: Context?,
            preResolvedReceiveDir: File?,
        ): ActiveClientSession {
            session.intentionalDisconnect.set(false)
            session._lastDisconnectWasNetworkDrop.value = false
            if (appCtx != null) {
                session.appContext = appCtx
                defaultAppContext = appCtx
            }
            if (preResolvedReceiveDir != null) {
                session.receiveDir = preResolvedReceiveDir
                try {
                    clientHandle.setFileReceiveDir(preResolvedReceiveDir.absolutePath)
                } catch (_: IllegalStateException) {
                    // Handle already destroyed.
                }
            }
            val welcomeInfo = try {
                clientHandle.welcome()
            } catch (e: RuntimeException) {
                session.intentionalDisconnect.set(true)
                session.closed.set(true)
                session.sessionScope.cancel()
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
            session.attachVisualCallbacks(clientHandle)
            session.syncNotificationBridgeRegistration()
            session.sendInitialPhoneStateIfReady()
            session._activeCodec.value = welcomeInfo.selectedCodec
            val w = welcomeInfo.width.toInt().takeIf { it > 0 } ?: target.maxWidth
            val h = welcomeInfo.height.toInt().takeIf { it > 0 } ?: target.maxHeight
            session.updateVideoSize(w, h)
            if (appCtx != null) {
                if (welcomeInfo.hostPlatform != FfiPlatform.ANDROID &&
                    VeloxPrefs.isSharpChroma444Enabled(appCtx)
                ) {
                    session.setChromaMode(FfiChromaMode.SHARP444, showNotice = false)
                }
                session.sessionScope.launch {
                    FileSyncStorage.cleanupStaleUploadStages(appCtx.cacheDir)
                }
            }
            session.startTelemetryPolling()
            return session
        }
    }
}
