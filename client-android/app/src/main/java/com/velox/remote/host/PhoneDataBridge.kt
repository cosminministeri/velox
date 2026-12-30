package com.velox.remote.host

import android.Manifest
import android.content.ActivityNotFoundException
import android.content.ContentUris
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Matrix
import android.net.Uri
import android.os.Build
import android.provider.ContactsContract
import android.provider.MediaStore
import android.provider.Telephony
import android.telephony.SmsManager
import android.util.Size
import androidx.core.content.ContextCompat
import androidx.core.graphics.scale
import com.velox.remote.ffi.FfiAetherContactEntry
import com.velox.remote.ffi.FfiAetherPhoneData
import com.velox.remote.ffi.FfiAetherPhoneDataKind
import com.velox.remote.ffi.FfiAetherPhotoItem
import com.velox.remote.ffi.FfiAetherRemoteCaptureMode
import com.velox.remote.ffi.FfiAetherSmsMessage
import com.velox.remote.ffi.FfiAetherSmsThread
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileInputStream
import java.io.IOException
import java.io.InputStream
import java.security.MessageDigest
import java.util.Locale
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.coroutines.coroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.getAndUpdate
import kotlinx.coroutines.isActive

/**
 * Pending remote camera capture request emitted by [PhoneDataBridge] and consumed by `MainActivity`.
 */
data class RemoteCaptureRequest(
    val sessionId: Long,
    val requestId: String,
    val mode: FfiAetherRemoteCaptureMode,
)

/**
 * Process-local handoff bridge between [PhoneDataBridge] (`TAKE_REMOTE_PHOTO` RPCs) and
 * `MainActivity` (`ActivityResultContracts.TakePicture`). Zero background threads or polling.
 */
object PendingRemoteCaptureBridge {
    private val foregroundFlag = AtomicBoolean(false)
    private val _pendingRequest = MutableStateFlow<RemoteCaptureRequest?>(null)
    val pendingRequest: StateFlow<RemoteCaptureRequest?> = _pendingRequest.asStateFlow()

    val isActivityForeground: Boolean
        get() = foregroundFlag.get()

    fun setActivityForeground(foreground: Boolean) {
        foregroundFlag.set(foreground)
    }

    @Synchronized
    fun submitRequest(request: RemoteCaptureRequest) {
        _pendingRequest.value = request
    }

    @Synchronized
    fun consumePendingRequest(): RemoteCaptureRequest? =
        _pendingRequest.getAndUpdate { null }

    @Synchronized
    fun clearIfOwner(sessionId: Long) {
        if (_pendingRequest.value?.sessionId == sessionId) {
            _pendingRequest.value = null
        }
    }
}

/**
 * Opt-in, permission-safe, `0%` idle handler for `PhoneDataV2` RPC & streaming commands
 * (SMS threads/send, Photo gallery/full-res streaming, Contacts lookup, safe Dialer launch,
 * and Remote Camera capture handoff). Runs strictly on demand when invoked by an authenticated PC.
 */
class PhoneDataBridge(
    context: Context,
    private val sessionId: Long,
    private val sendPhoneData: (FfiAetherPhoneData) -> Boolean,
) {
    private val appContext: Context = context.applicationContext ?: context
    private val disposed = AtomicBoolean(false)

    suspend fun handleIncomingCommand(data: FfiAetherPhoneData) {
        if (disposed.get() || !coroutineContext.isActive) return
        val reqId = sanitizeRequiredId(data.requestId, "req_0")
        when (data.kind) {
            FfiAetherPhoneDataKind.REQUEST_SMS_THREADS ->
                handleRequestSmsThreads(reqId, data.limit.toInt())

            FfiAetherPhoneDataKind.SEND_SMS ->
                handleSendSms(reqId, data.address, data.body)

            FfiAetherPhoneDataKind.REQUEST_PHOTO_LIST ->
                handleRequestPhotoList(
                    reqId,
                    data.album,
                    data.offset.coerceAtMost(Int.MAX_VALUE.toUInt()).toInt(),
                    data.limit.toInt(),
                )

            FfiAetherPhoneDataKind.REQUEST_PHOTO_FULL ->
                handleRequestPhotoFull(reqId, data.photoId)

            FfiAetherPhoneDataKind.REQUEST_CONTACTS ->
                handleRequestContacts(reqId, data.query, data.limit.toInt())

            FfiAetherPhoneDataKind.DIAL_PHONE ->
                handleDialPhone(data.phoneNumber)

            FfiAetherPhoneDataKind.TAKE_REMOTE_PHOTO ->
                handleTakeRemotePhoto(data)

            FfiAetherPhoneDataKind.SMS_THREADS_RESPONSE,
            FfiAetherPhoneDataKind.SEND_SMS_RESULT,
            FfiAetherPhoneDataKind.PHOTO_LIST_RESPONSE,
            FfiAetherPhoneDataKind.PHOTO_FULL_CHUNK,
            FfiAetherPhoneDataKind.CONTACTS_RESPONSE,
            FfiAetherPhoneDataKind.REMOTE_PHOTO_STATUS,
            -> Unit
        }
    }

    /**
     * Handles `TAKE_REMOTE_PHOTO` without blocking heavy query/stream mutexes while the camera
     * Activity is open.
     */
    fun handleTakeRemotePhoto(data: FfiAetherPhoneData) {
        if (disposed.get()) return
        val reqId = sanitizeRequiredId(data.requestId, "req_cam")
        val hasCamera = try {
            appContext.packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY)
        } catch (_: RuntimeException) {
            false
        }
        if (!hasCamera) {
            sendRemotePhotoStatus(reqId, ok = false, detail = "camera_unavailable")
            return
        }
        if (!PendingRemoteCaptureBridge.isActivityForeground) {
            sendRemotePhotoStatus(reqId, ok = false, detail = "open_velox_on_phone")
            return
        }
        PendingRemoteCaptureBridge.submitRequest(
            RemoteCaptureRequest(
                sessionId = sessionId,
                requestId = reqId,
                mode = data.captureMode,
            ),
        )
        sendRemotePhotoStatus(reqId, ok = true, detail = "camera_opened")
    }

    /**
     * Streams a freshly captured JPEG file from `MainActivity` back to the PC as paced `64 KiB`
     * `PHOTO_FULL_CHUNK` frames and always deletes the temporary file in `finally`.
     */
    suspend fun streamCapturedPhotoFile(
        requestId: String,
        photoFile: File,
        mode: FfiAetherRemoteCaptureMode,
    ) {
        val reqId = sanitizeRequiredId(requestId, "req_cam")
        try {
            if (disposed.get() || !coroutineContext.isActive) return
            if (!photoFile.isFile) {
                sendRemotePhotoStatus(reqId, ok = false, detail = "capture_missing")
                return
            }
            val totalSize = photoFile.length()
            if (totalSize <= 0L) {
                sendRemotePhotoStatus(reqId, ok = false, detail = "empty_capture")
                return
            }
            if (totalSize > MAX_PHOTO_FULL_TOTAL_BYTES) {
                sendRemotePhotoStatus(reqId, ok = false, detail = "photo_too_large")
                return
            }
            val modePrefix = when (mode) {
                FfiAetherRemoteCaptureMode.DOCUMENT_SCAN -> "velox_doc"
                FfiAetherRemoteCaptureMode.PHOTO -> "velox_photo"
            }
            val stamp = (System.currentTimeMillis() / 1_000L).coerceAtLeast(0L)
            val safePhotoId = sanitizeRequiredId("remote_$reqId", "remote_$stamp")
            val safeFileName = sanitizeSafeFileName("${modePrefix}_${stamp}.jpg", "velox_photo.jpg")
            val ok = FileInputStream(photoFile).use { stream ->
                streamInputAsPhotoChunks(
                    requestId = reqId,
                    photoId = safePhotoId,
                    fileName = safeFileName,
                    totalSize = totalSize,
                    input = stream,
                )
            }
            if (!disposed.get() && coroutineContext.isActive) {
                sendRemotePhotoStatus(
                    reqId,
                    ok = ok,
                    detail = if (ok) "uploaded" else "upload_failed",
                )
            }
        } catch (_: IOException) {
            if (!disposed.get()) {
                sendRemotePhotoStatus(reqId, ok = false, detail = "read_error")
            }
        } catch (_: SecurityException) {
            if (!disposed.get()) {
                sendRemotePhotoStatus(reqId, ok = false, detail = "permission_denied")
            }
        } catch (_: RuntimeException) {
            if (!disposed.get()) {
                sendRemotePhotoStatus(reqId, ok = false, detail = "capture_failed")
            }
        } finally {
            runCatching { photoFile.delete() }
        }
    }

    fun sendRemotePhotoStatus(requestId: String, ok: Boolean, detail: String) {
        if (disposed.get()) return
        val reqId = sanitizeRequiredId(requestId, "req_cam")
        sendPhoneData(
            basePhoneData(
                requestId = reqId,
                kind = FfiAetherPhoneDataKind.REMOTE_PHOTO_STATUS,
            ).copy(
                ok = ok,
                detail = sanitizeDetail(detail),
            ),
        )
    }

    fun dispose() {
        if (!disposed.compareAndSet(false, true)) return
        PendingRemoteCaptureBridge.clearIfOwner(sessionId)
        cleanupCameraCacheDir(appContext, maxAgeMs = 0L)
    }

    private fun handleRequestSmsThreads(requestId: String, rawLimit: Int) {
        if (!hasPermission(appContext, Manifest.permission.READ_SMS)) {
            sendPhoneData(
                basePhoneData(
                    requestId = requestId,
                    kind = FfiAetherPhoneDataKind.SMS_THREADS_RESPONSE,
                ).copy(
                    threads = emptyList(),
                    permissionMissing = true,
                ),
            )
            return
        }

        val threadLimit = rawLimit.coerceIn(1, MAX_SMS_THREADS)
        val canReadContacts = hasPermission(appContext, Manifest.permission.READ_CONTACTS)
        val contactCache = HashMap<String, String?>()

        class ThreadAcc(
            val threadId: String,
            val address: String,
            var contactName: String?,
            var snippet: String,
            var unreadCount: Int,
            var latestTimestampUnix: ULong,
            val messages: MutableList<FfiAetherSmsMessage> = ArrayList(MAX_SMS_MESSAGES_PER_THREAD),
        )

        val orderedThreads = LinkedHashMap<String, ThreadAcc>(threadLimit)
        val projection = arrayOf(
            Telephony.Sms._ID,
            Telephony.Sms.THREAD_ID,
            Telephony.Sms.ADDRESS,
            Telephony.Sms.BODY,
            Telephony.Sms.TYPE,
            Telephony.Sms.DATE,
            Telephony.Sms.READ,
        )

        try {
            appContext.contentResolver.query(
                Telephony.Sms.CONTENT_URI,
                projection,
                null,
                null,
                "${Telephony.Sms.DATE} DESC",
            )?.use { cursor ->
                val idxId = cursor.getColumnIndex(Telephony.Sms._ID)
                val idxThreadId = cursor.getColumnIndex(Telephony.Sms.THREAD_ID)
                val idxAddress = cursor.getColumnIndex(Telephony.Sms.ADDRESS)
                val idxBody = cursor.getColumnIndex(Telephony.Sms.BODY)
                val idxType = cursor.getColumnIndex(Telephony.Sms.TYPE)
                val idxDate = cursor.getColumnIndex(Telephony.Sms.DATE)
                val idxRead = cursor.getColumnIndex(Telephony.Sms.READ)

                var scannedRows = 0
                while (cursor.moveToNext() && scannedRows < MAX_SMS_CURSOR_SCAN_ROWS) {
                    if (disposed.get()) return
                    scannedRows += 1

                    val rawAddress = if (idxAddress >= 0) cursor.getString(idxAddress) else null
                    val cleanAddress = VeloxNotificationListenerService.sanitizeSingleLineUtf8(
                        rawAddress.orEmpty(),
                        MAX_SMS_ADDRESS_BYTES,
                    )
                    if (isUnicodeBlank(cleanAddress)) continue

                    val rawThreadId = if (idxThreadId >= 0) cursor.getString(idxThreadId) else null
                    val threadId = sanitizeRequiredId(
                        rawThreadId.orEmpty(),
                        "t_${cleanAddress.hashCode().toUInt()}",
                    )

                    val existing = orderedThreads[threadId]
                    if (existing == null && orderedThreads.size >= threadLimit) {
                        continue
                    }

                    val rawBody = if (idxBody >= 0) cursor.getString(idxBody) else null
                    val cleanBody = VeloxNotificationListenerService.sanitizeMultiLineUtf8(
                        rawBody.orEmpty(),
                        MAX_SMS_BODY_BYTES,
                    )
                    val smsType = if (idxType >= 0) cursor.getInt(idxType) else Telephony.Sms.MESSAGE_TYPE_INBOX
                    val incoming = smsType == Telephony.Sms.MESSAGE_TYPE_INBOX
                    val dateMs = if (idxDate >= 0) cursor.getLong(idxDate) else 0L
                    val timestampUnix = (dateMs / 1_000L).coerceAtLeast(0L).toULong()
                    val isUnread = incoming && (if (idxRead >= 0) cursor.getInt(idxRead) == 0 else false)

                    val acc = if (existing != null) {
                        existing
                    } else {
                        val resolvedName = if (canReadContacts) {
                            contactCache.getOrPut(cleanAddress) {
                                lookupContactNameByPhone(cleanAddress)
                            }
                        } else {
                            null
                        }
                        val snippet = VeloxNotificationListenerService.sanitizeMultiLineUtf8(
                            rawBody.orEmpty(),
                            MAX_SMS_SNIPPET_BYTES,
                        )
                        val created = ThreadAcc(
                            threadId = threadId,
                            address = cleanAddress,
                            contactName = resolvedName,
                            snippet = snippet,
                            unreadCount = 0,
                            latestTimestampUnix = timestampUnix,
                        )
                        orderedThreads[threadId] = created
                        created
                    }

                    if (isUnread && acc.unreadCount < UShort.MAX_VALUE.toInt()) {
                        acc.unreadCount += 1
                    }

                    if (acc.messages.size < MAX_SMS_MESSAGES_PER_THREAD) {
                        val rawMsgId = if (idxId >= 0) cursor.getString(idxId) else null
                        val msgId = sanitizeRequiredId(rawMsgId.orEmpty(), "m_$scannedRows")
                        acc.messages.add(
                            FfiAetherSmsMessage(
                                id = msgId,
                                address = cleanAddress,
                                contactName = acc.contactName,
                                body = cleanBody,
                                incoming = incoming,
                                timestampUnix = timestampUnix,
                            ),
                        )
                    }
                }
            }
        } catch (_: SecurityException) {
            sendPhoneData(
                basePhoneData(
                    requestId = requestId,
                    kind = FfiAetherPhoneDataKind.SMS_THREADS_RESPONSE,
                ).copy(
                    threads = emptyList(),
                    permissionMissing = true,
                ),
            )
            return
        } catch (_: RuntimeException) {
            // Fall through with partial/empty threads collected safely.
        }

        val resultThreads = orderedThreads.values.map { acc ->
            FfiAetherSmsThread(
                threadId = acc.threadId,
                address = acc.address,
                contactName = acc.contactName,
                snippet = acc.snippet,
                unreadCount = acc.unreadCount.coerceIn(0, UShort.MAX_VALUE.toInt()).toUShort(),
                timestampUnix = acc.latestTimestampUnix,
                messages = acc.messages.asReversed(),
            )
        }

        sendPhoneData(
            basePhoneData(
                requestId = requestId,
                kind = FfiAetherPhoneDataKind.SMS_THREADS_RESPONSE,
            ).copy(
                threads = resultThreads,
                permissionMissing = false,
            ),
        )
    }

    private fun handleSendSms(requestId: String, rawAddress: String, rawBody: String) {
        if (!hasPermission(appContext, Manifest.permission.SEND_SMS)) {
            sendSmsResult(requestId, ok = false, detail = "permission_missing")
            return
        }
        val cleanAddress = rawAddress.trim()
        val cleanBody = VeloxNotificationListenerService.sanitizeMultiLineUtf8(
            rawBody,
            MAX_SMS_BODY_BYTES,
        )
        if (!isValidSendSmsAddress(cleanAddress) || isUnicodeBlank(cleanBody)) {
            sendSmsResult(requestId, ok = false, detail = "invalid_sms_args")
            return
        }

        val smsManager: SmsManager? = try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                appContext.getSystemService(SmsManager::class.java)
            } else {
                @Suppress("DEPRECATION")
                SmsManager.getDefault()
            }
        } catch (_: RuntimeException) {
            null
        }
        if (smsManager == null) {
            sendSmsResult(requestId, ok = false, detail = "sms_unavailable")
            return
        }

        try {
            val parts = smsManager.divideMessage(cleanBody)
            if (parts == null || parts.size <= 1) {
                smsManager.sendTextMessage(cleanAddress, null, cleanBody, null, null)
            } else {
                smsManager.sendMultipartTextMessage(cleanAddress, null, parts, null, null)
            }
            sendSmsResult(requestId, ok = true, detail = "sent")
        } catch (_: SecurityException) {
            sendSmsResult(requestId, ok = false, detail = "permission_missing")
        } catch (e: IllegalArgumentException) {
            sendSmsResult(requestId, ok = false, detail = e.message ?: "invalid_sms_args")
        } catch (e: RuntimeException) {
            sendSmsResult(requestId, ok = false, detail = e.message ?: "send_failed")
        }
    }

    private fun sendSmsResult(requestId: String, ok: Boolean, detail: String) {
        sendPhoneData(
            basePhoneData(
                requestId = requestId,
                kind = FfiAetherPhoneDataKind.SEND_SMS_RESULT,
            ).copy(
                ok = ok,
                detail = sanitizeDetail(detail),
            ),
        )
    }

    private fun handleRequestPhotoList(
        requestId: String,
        albumFilter: String?,
        rawOffset: Int,
        rawLimit: Int,
    ) {
        if (!hasPhotosPermission(appContext)) {
            sendPhoneData(
                basePhoneData(
                    requestId = requestId,
                    kind = FfiAetherPhoneDataKind.PHOTO_LIST_RESPONSE,
                ).copy(
                    items = emptyList(),
                    totalCount = 0u,
                    permissionMissing = true,
                ),
            )
            return
        }

        val limit = rawLimit.coerceIn(1, MAX_PHOTO_LIST_ITEMS)
        val offset = rawOffset.coerceAtLeast(0)
        val cleanAlbumFilter = albumFilter?.trim()?.takeIf { it.isNotEmpty() }
        val selection = if (cleanAlbumFilter != null) {
            "${MediaStore.Images.Media.BUCKET_DISPLAY_NAME} = ?"
        } else {
            null
        }
        val selectionArgs = cleanAlbumFilter?.let { arrayOf(it) }
        val projection = arrayOf(
            MediaStore.Images.Media._ID,
            MediaStore.Images.Media.DISPLAY_NAME,
            MediaStore.Images.Media.BUCKET_DISPLAY_NAME,
            MediaStore.Images.Media.WIDTH,
            MediaStore.Images.Media.HEIGHT,
            MediaStore.Images.Media.SIZE,
            MediaStore.Images.Media.DATE_ADDED,
            MediaStore.Images.Media.DATE_MODIFIED,
            MediaStore.Images.Media.ORIENTATION,
        )

        val items = ArrayList<FfiAetherPhotoItem>(limit)
        var totalCount = 0u
        var aggregateThumbBytes = 0

        try {
            appContext.contentResolver.query(
                MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
                projection,
                selection,
                selectionArgs,
                "${MediaStore.Images.Media.DATE_ADDED} DESC, ${MediaStore.Images.Media._ID} DESC",
            )?.use { cursor ->
                totalCount = cursor.count.coerceAtLeast(0).toUInt()
                if (offset >= cursor.count || !cursor.moveToPosition(offset)) {
                    return@use
                }
                val idxId = cursor.getColumnIndex(MediaStore.Images.Media._ID)
                val idxName = cursor.getColumnIndex(MediaStore.Images.Media.DISPLAY_NAME)
                val idxBucket = cursor.getColumnIndex(MediaStore.Images.Media.BUCKET_DISPLAY_NAME)
                val idxWidth = cursor.getColumnIndex(MediaStore.Images.Media.WIDTH)
                val idxHeight = cursor.getColumnIndex(MediaStore.Images.Media.HEIGHT)
                val idxSize = cursor.getColumnIndex(MediaStore.Images.Media.SIZE)
                val idxDateAdded = cursor.getColumnIndex(MediaStore.Images.Media.DATE_ADDED)
                val idxDateModified = cursor.getColumnIndex(MediaStore.Images.Media.DATE_MODIFIED)
                val idxOrientation = cursor.getColumnIndex(MediaStore.Images.Media.ORIENTATION)

                var taken = 0
                do {
                    if (disposed.get()) return
                    val id = if (idxId >= 0) cursor.getLong(idxId) else -1L
                    if (id <= 0L) continue

                    val rawName = if (idxName >= 0) cursor.getString(idxName) else null
                    val rawBucket = if (idxBucket >= 0) cursor.getString(idxBucket) else null
                    val width = if (idxWidth >= 0) cursor.getInt(idxWidth).coerceAtLeast(0) else 0
                    val height = if (idxHeight >= 0) cursor.getInt(idxHeight).coerceAtLeast(0) else 0
                    val sizeBytes = if (idxSize >= 0) cursor.getLong(idxSize).coerceAtLeast(0L) else 0L
                    val dateAdded = if (idxDateAdded >= 0) cursor.getLong(idxDateAdded) else 0L
                    val dateModified = if (idxDateModified >= 0) cursor.getLong(idxDateModified) else 0L
                    val orientation = if (idxOrientation >= 0) cursor.getInt(idxOrientation) else 0
                    val tsUnix = (if (dateAdded > 0L) dateAdded else dateModified).coerceAtLeast(0L).toULong()

                    val photoUri = ContentUris.withAppendedId(
                        MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
                        id,
                    )
                    val remainingBudget = MAX_THUMB_AGGREGATE_BYTES - aggregateThumbBytes
                    val thumbBytes = if (remainingBudget > 0) {
                        val encoded = decodeScaledThumbnailJpeg(photoUri, orientation)
                        if (encoded.size <= MAX_THUMB_PER_ITEM_BYTES && encoded.size <= remainingBudget) {
                            aggregateThumbBytes += encoded.size
                            encoded
                        } else {
                            ByteArray(0)
                        }
                    } else {
                        ByteArray(0)
                    }

                    items.add(
                        FfiAetherPhotoItem(
                            photoId = id.toString(),
                            fileName = sanitizeSafeFileName(rawName.orEmpty(), "photo_${id}.jpg"),
                            album = VeloxNotificationListenerService.sanitizeSingleLineUtf8(
                                rawBucket.orEmpty(),
                                MAX_PHOTO_ALBUM_BYTES,
                            ),
                            width = width.toUInt(),
                            height = height.toUInt(),
                            sizeBytes = sizeBytes.toULong(),
                            timestampUnix = tsUnix,
                            thumbJpeg = thumbBytes,
                        ),
                    )
                    taken += 1
                } while (taken < limit && cursor.moveToNext())
            }
        } catch (_: SecurityException) {
            sendPhoneData(
                basePhoneData(
                    requestId = requestId,
                    kind = FfiAetherPhoneDataKind.PHOTO_LIST_RESPONSE,
                ).copy(
                    items = emptyList(),
                    totalCount = 0u,
                    permissionMissing = true,
                ),
            )
            return
        } catch (_: RuntimeException) {
            // Return whatever items were safely decoded.
        }

        sendPhoneData(
            basePhoneData(
                requestId = requestId,
                kind = FfiAetherPhoneDataKind.PHOTO_LIST_RESPONSE,
            ).copy(
                items = items,
                totalCount = totalCount,
                permissionMissing = false,
            ),
        )
    }

    private suspend fun handleRequestPhotoFull(requestId: String, rawPhotoId: String) {
        if (!hasPhotosPermission(appContext)) {
            sendRemotePhotoStatus(requestId, ok = false, detail = "permission_missing")
            return
        }
        val cleanIdStr = rawPhotoId.trim()
        val numericId = cleanIdStr.toLongOrNull()
        if (numericId == null || numericId <= 0L || cleanIdStr.any { !it.isDigit() }) {
            sendRemotePhotoStatus(requestId, ok = false, detail = "invalid_photo_id")
            return
        }

        val uri = ContentUris.withAppendedId(
            MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
            numericId,
        )

        var displayName = ""
        var mediaStoreSize = -1L
        try {
            appContext.contentResolver.query(
                uri,
                arrayOf(MediaStore.Images.Media.DISPLAY_NAME, MediaStore.Images.Media.SIZE),
                null,
                null,
                null,
            )?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val idxName = cursor.getColumnIndex(MediaStore.Images.Media.DISPLAY_NAME)
                    val idxSize = cursor.getColumnIndex(MediaStore.Images.Media.SIZE)
                    if (idxName >= 0) displayName = cursor.getString(idxName).orEmpty()
                    if (idxSize >= 0) mediaStoreSize = cursor.getLong(idxSize)
                }
            }
        } catch (_: SecurityException) {
            sendRemotePhotoStatus(requestId, ok = false, detail = "permission_missing")
            return
        } catch (_: RuntimeException) {
            // Proceed to descriptor lookup below.
        }

        val safeFileName = sanitizeSafeFileName(displayName, "photo_${numericId}.jpg")
        try {
            val afd = appContext.contentResolver.openAssetFileDescriptor(uri, "r")
            if (afd == null) {
                sendRemotePhotoStatus(requestId, ok = false, detail = "photo_not_found")
                return
            }
            val statSize = afd.length
            if (statSize > 0L) {
                afd.use { descriptor ->
                    if (statSize > MAX_PHOTO_FULL_TOTAL_BYTES) {
                        sendRemotePhotoStatus(requestId, ok = false, detail = "photo_too_large")
                        return
                    }
                    descriptor.createInputStream().use { input ->
                        val ok = streamInputAsPhotoChunks(
                            requestId = requestId,
                            photoId = numericId.toString(),
                            fileName = safeFileName,
                            totalSize = statSize,
                            input = input,
                        )
                        if (!ok && !disposed.get() && coroutineContext.isActive) {
                            sendRemotePhotoStatus(requestId, ok = false, detail = "stream_interrupted")
                        }
                    }
                }
            } else {
                // Android 10-15 MediaStore EXIF GPS redaction or virtual providers may report
                // UNKNOWN_LENGTH (-1). Pre-measure exact readable length in a fast buffered pass.
                runCatching { afd.close() }
                val measuredSize = measureReadableSize(uri)
                if (disposed.get() || !coroutineContext.isActive) return
                val resolvedSize = when {
                    measuredSize != null -> measuredSize
                    mediaStoreSize > 0L -> mediaStoreSize
                    else -> -1L
                }
                if (resolvedSize <= 0L) {
                    sendRemotePhotoStatus(requestId, ok = false, detail = "photo_empty")
                    return
                }
                if (resolvedSize > MAX_PHOTO_FULL_TOTAL_BYTES) {
                    sendRemotePhotoStatus(requestId, ok = false, detail = "photo_too_large")
                    return
                }
                val stream = appContext.contentResolver.openInputStream(uri)
                if (stream == null) {
                    sendRemotePhotoStatus(requestId, ok = false, detail = "photo_not_found")
                    return
                }
                stream.use { input ->
                    val ok = streamInputAsPhotoChunks(
                        requestId = requestId,
                        photoId = numericId.toString(),
                        fileName = safeFileName,
                        totalSize = resolvedSize,
                        input = input,
                    )
                    if (!ok && !disposed.get() && coroutineContext.isActive) {
                        sendRemotePhotoStatus(requestId, ok = false, detail = "stream_interrupted")
                    }
                }
            }
        } catch (_: SecurityException) {
            sendRemotePhotoStatus(requestId, ok = false, detail = "permission_missing")
        } catch (_: IOException) {
            sendRemotePhotoStatus(requestId, ok = false, detail = "photo_read_error")
        } catch (_: RuntimeException) {
            sendRemotePhotoStatus(requestId, ok = false, detail = "photo_read_error")
        }
    }

    private suspend fun measureReadableSize(uri: Uri): Long? {
        val stream = appContext.contentResolver.openInputStream(uri) ?: return null
        stream.use { input ->
            val buf = ByteArray(PHOTO_CHUNK_BYTES)
            var total = 0L
            while (true) {
                if (disposed.get() || !coroutineContext.isActive) return null
                val read = input.read(buf)
                if (read < 0) break
                total += read.toLong()
                if (total > MAX_PHOTO_FULL_TOTAL_BYTES) {
                    return MAX_PHOTO_FULL_TOTAL_BYTES + 1L
                }
            }
            return total
        }
    }

    private suspend fun streamInputAsPhotoChunks(
        requestId: String,
        photoId: String,
        fileName: String,
        totalSize: Long,
        input: InputStream,
    ): Boolean {
        if (totalSize <= 0L || totalSize > MAX_PHOTO_FULL_TOTAL_BYTES) {
            return false
        }
        val digest = MessageDigest.getInstance("SHA-256")
        var curBuf = ByteArray(PHOTO_CHUNK_BYTES)
        var nextBuf = ByteArray(PHOTO_CHUNK_BYTES)

        var offset = 0L
        var bytesSent = 0L
        val firstCap = minOf(PHOTO_CHUNK_BYTES.toLong(), totalSize).toInt()
        var curLen = readUpTo(input, curBuf, firstCap)
        if (curLen <= 0) {
            return false
        }

        while (curLen > 0) {
            if (disposed.get() || !coroutineContext.isActive) return false

            val endOffset = offset + curLen.toLong()
            if (endOffset > totalSize) {
                return false
            }

            val remainingAfterCur = totalSize - endOffset
            val nextLen = if (remainingAfterCur > 0L) {
                readUpTo(input, nextBuf, minOf(PHOTO_CHUNK_BYTES.toLong(), remainingAfterCur).toInt())
            } else {
                // Stream reached `totalSize`: probe for unexpected extra bytes so we never
                // silently truncate a photo or violate `offset + chunk.len <= total_size`.
                if (input.read() != -1) {
                    return false
                }
                0
            }
            val isEof = nextLen <= 0
            val chunkSlice = if (curLen == curBuf.size) curBuf else curBuf.copyOf(curLen)
            digest.update(chunkSlice)
            bytesSent += curLen.toLong()
            val shaHex = if (isEof && bytesSent > 0L) bytesToLowerHex(digest.digest()) else null

            val sent = sendPhoneData(
                basePhoneData(
                    requestId = requestId,
                    kind = FfiAetherPhoneDataKind.PHOTO_FULL_CHUNK,
                ).copy(
                    photoId = photoId,
                    fileName = fileName,
                    totalSize = totalSize.toULong(),
                    chunkOffset = offset.toULong(),
                    chunkData = chunkSlice,
                    eof = isEof,
                    sha256Hex = shaHex,
                ),
            )
            if (!sent) return false

            offset = endOffset
            if (isEof) {
                return true
            }

            // Light pacing: <= ~166 chunks/sec, safely below core's 200 chunks/sec budget.
            delay(PHOTO_CHUNK_PACING_DELAY_MS)
            val swap = curBuf
            curBuf = nextBuf
            nextBuf = swap
            curLen = nextLen
        }
        return false
    }

    private fun handleRequestContacts(requestId: String, rawQuery: String, rawLimit: Int) {
        if (!hasPermission(appContext, Manifest.permission.READ_CONTACTS)) {
            sendPhoneData(
                basePhoneData(
                    requestId = requestId,
                    kind = FfiAetherPhoneDataKind.CONTACTS_RESPONSE,
                ).copy(
                    contacts = emptyList(),
                    permissionMissing = true,
                ),
            )
            return
        }

        val limit = rawLimit.coerceIn(1, MAX_CONTACTS_LIMIT)
        val queryLower = rawQuery.trim().lowercase(Locale.ROOT)
        val queryDigits = queryLower.filter { it.isDigit() }
        val projection = arrayOf(
            ContactsContract.CommonDataKinds.Phone.CONTACT_ID,
            ContactsContract.CommonDataKinds.Phone.DISPLAY_NAME,
            ContactsContract.CommonDataKinds.Phone.NUMBER,
        )

        val contacts = ArrayList<FfiAetherContactEntry>(limit)
        val seenKeys = HashSet<String>(limit * 2)

        try {
            appContext.contentResolver.query(
                ContactsContract.CommonDataKinds.Phone.CONTENT_URI,
                projection,
                null,
                null,
                "${ContactsContract.CommonDataKinds.Phone.DISPLAY_NAME} ASC",
            )?.use { cursor ->
                val idxContactId = cursor.getColumnIndex(ContactsContract.CommonDataKinds.Phone.CONTACT_ID)
                val idxDisplayName = cursor.getColumnIndex(ContactsContract.CommonDataKinds.Phone.DISPLAY_NAME)
                val idxNumber = cursor.getColumnIndex(ContactsContract.CommonDataKinds.Phone.NUMBER)

                var rowIdx = 0
                while (cursor.moveToNext() && contacts.size < limit) {
                    if (disposed.get()) return
                    rowIdx += 1

                    val rawNumber = if (idxNumber >= 0) cursor.getString(idxNumber) else null
                    val cleanNumber = VeloxNotificationListenerService.sanitizeSingleLineUtf8(
                        rawNumber.orEmpty(),
                        MAX_PHONE_NUMBER_BYTES,
                    )
                    if (isUnicodeBlank(cleanNumber)) continue

                    val rawName = if (idxDisplayName >= 0) cursor.getString(idxDisplayName) else null
                    val cleanName = VeloxNotificationListenerService.sanitizeSingleLineUtf8(
                        rawName.orEmpty(),
                        MAX_CONTACT_NAME_BYTES,
                    )

                    if (queryLower.isNotEmpty()) {
                        val nameMatch = cleanName.lowercase(Locale.ROOT).contains(queryLower)
                        val numberMatch = cleanNumber.lowercase(Locale.ROOT).contains(queryLower) ||
                            (queryDigits.length >= 2 && cleanNumber.filter { it.isDigit() }.contains(queryDigits))
                        if (!nameMatch && !numberMatch) continue
                    }

                    val normalizedDigits = cleanNumber.filter { it.isDigit() || it == '+' }
                    val dedupKey = "${cleanName.lowercase(Locale.ROOT)}|$normalizedDigits"
                    if (!seenKeys.add(dedupKey)) continue

                    val rawContactId = if (idxContactId >= 0) cursor.getString(idxContactId) else null
                    val contactId = sanitizeRequiredId(rawContactId.orEmpty(), "c_$rowIdx")
                    contacts.add(
                        FfiAetherContactEntry(
                            contactId = contactId,
                            displayName = cleanName,
                            phoneNumber = cleanNumber,
                        ),
                    )
                }
            }
        } catch (_: SecurityException) {
            sendPhoneData(
                basePhoneData(
                    requestId = requestId,
                    kind = FfiAetherPhoneDataKind.CONTACTS_RESPONSE,
                ).copy(
                    contacts = emptyList(),
                    permissionMissing = true,
                ),
            )
            return
        } catch (_: RuntimeException) {
            // Return whatever contacts were collected safely.
        }

        sendPhoneData(
            basePhoneData(
                requestId = requestId,
                kind = FfiAetherPhoneDataKind.CONTACTS_RESPONSE,
            ).copy(
                contacts = contacts,
                permissionMissing = false,
            ),
        )
    }

    private fun handleDialPhone(rawPhoneNumber: String) {
        val sanitized = sanitizeDialPhoneNumber(rawPhoneNumber) ?: return
        val dialIntent = Intent(Intent.ACTION_DIAL, Uri.fromParts("tel", sanitized, null)).apply {
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        try {
            appContext.startActivity(dialIntent)
        } catch (_: ActivityNotFoundException) {
            // Device without a dialer (e.g. Wi-Fi tablet).
        } catch (_: SecurityException) {
            // Blocked by device policy.
        } catch (_: RuntimeException) {
            // Defensive guard.
        }
    }

    private fun lookupContactNameByPhone(address: String): String? {
        val trimmed = address.trim()
        if (trimmed.isEmpty()) return null
        val uri = Uri.withAppendedPath(
            ContactsContract.PhoneLookup.CONTENT_FILTER_URI,
            Uri.encode(trimmed),
        )
        return try {
            appContext.contentResolver.query(
                uri,
                arrayOf(ContactsContract.PhoneLookup.DISPLAY_NAME),
                null,
                null,
                null,
            )?.use { cursor ->
                if (!cursor.moveToFirst()) return@use null
                val raw = cursor.getString(0).orEmpty()
                VeloxNotificationListenerService.sanitizeSingleLineUtf8(
                    raw,
                    MAX_CONTACT_NAME_BYTES,
                ).takeIf { it.isNotEmpty() }
            }
        } catch (_: SecurityException) {
            null
        } catch (_: RuntimeException) {
            null
        }
    }

    private fun decodeScaledThumbnailJpeg(uri: Uri, mediaStoreOrientation: Int): ByteArray {
        var sourceBitmap: Bitmap? = null
        var finalBitmap: Bitmap? = null
        try {
            sourceBitmap = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                try {
                    appContext.contentResolver.loadThumbnail(
                        uri,
                        Size(THUMB_MAX_DIM_PX, THUMB_MAX_DIM_PX),
                        null,
                    )
                } catch (_: IOException) {
                    null
                } catch (_: RuntimeException) {
                    null
                }
            } else {
                null
            }

            if (sourceBitmap == null) {
                sourceBitmap = decodeSampledBitmapFallback(uri, mediaStoreOrientation)
            }
            val decoded = sourceBitmap ?: return ByteArray(0)
            finalBitmap = scaleBitmapToMaxDim(decoded, THUMB_MAX_DIM_PX)
            val baos = ByteArrayOutputStream(8 * 1024)
            finalBitmap.compress(Bitmap.CompressFormat.JPEG, THUMB_JPEG_QUALITY, baos)
            var bytes = baos.toByteArray()
            if (bytes.size > MAX_THUMB_PER_ITEM_BYTES) {
                baos.reset()
                finalBitmap.compress(Bitmap.CompressFormat.JPEG, THUMB_JPEG_FALLBACK_QUALITY, baos)
                bytes = baos.toByteArray()
            }
            return if (bytes.size <= MAX_THUMB_PER_ITEM_BYTES) bytes else ByteArray(0)
        } catch (_: OutOfMemoryError) {
            return ByteArray(0)
        } catch (_: RuntimeException) {
            return ByteArray(0)
        } finally {
            if (finalBitmap != null && finalBitmap !== sourceBitmap && !finalBitmap.isRecycled) {
                finalBitmap.recycle()
            }
            if (sourceBitmap != null && !sourceBitmap.isRecycled) {
                sourceBitmap.recycle()
            }
        }
    }

    private fun decodeSampledBitmapFallback(uri: Uri, orientation: Int): Bitmap? {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        try {
            appContext.contentResolver.openInputStream(uri)?.use { stream ->
                BitmapFactory.decodeStream(stream, null, bounds)
            }
        } catch (_: IOException) {
            return null
        } catch (_: SecurityException) {
            return null
        } catch (_: RuntimeException) {
            return null
        }

        if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return null
        val sampleSize = computeInSampleSize(bounds.outWidth, bounds.outHeight, THUMB_MAX_DIM_PX)
        val decodeOpts = BitmapFactory.Options().apply {
            inSampleSize = sampleSize
            inPreferredConfig = Bitmap.Config.RGB_565
        }
        val rawBitmap = try {
            appContext.contentResolver.openInputStream(uri)?.use { stream ->
                BitmapFactory.decodeStream(stream, null, decodeOpts)
            }
        } catch (_: IOException) {
            null
        } catch (_: SecurityException) {
            null
        } catch (_: RuntimeException) {
            null
        } ?: return null

        val normalizedOrientation = ((orientation % 360) + 360) % 360
        if (normalizedOrientation == 0) return rawBitmap

        var rotated: Bitmap? = null
        return try {
            val matrix = Matrix().apply { postRotate(normalizedOrientation.toFloat()) }
            rotated = Bitmap.createBitmap(
                rawBitmap,
                0,
                0,
                rawBitmap.width,
                rawBitmap.height,
                matrix,
                true,
            )
            if (rotated !== rawBitmap && !rawBitmap.isRecycled) {
                rawBitmap.recycle()
            }
            rotated
        } catch (_: OutOfMemoryError) {
            rotated?.takeUnless { it.isRecycled }?.recycle()
            rawBitmap
        } catch (_: RuntimeException) {
            rotated?.takeUnless { it.isRecycled }?.recycle()
            rawBitmap
        }
    }

    private fun scaleBitmapToMaxDim(src: Bitmap, maxDim: Int): Bitmap {
        val w = src.width
        val h = src.height
        if (w <= maxDim && h <= maxDim) return src
        val ratio = minOf(maxDim.toFloat() / w.toFloat(), maxDim.toFloat() / h.toFloat())
        val targetW = (w * ratio).toInt().coerceAtLeast(1)
        val targetH = (h * ratio).toInt().coerceAtLeast(1)
        return src.scale(targetW, targetH, filter = true)
    }

    private fun computeInSampleSize(width: Int, height: Int, targetMax: Int): Int {
        var sample = 1
        var halfW = width / 2
        var halfH = height / 2
        while (halfW / sample >= targetMax && halfH / sample >= targetMax) {
            sample *= 2
        }
        return sample.coerceAtLeast(1)
    }

    private fun basePhoneData(
        requestId: String,
        kind: FfiAetherPhoneDataKind,
    ): FfiAetherPhoneData = FfiAetherPhoneData(
        schemaVersion = SCHEMA_VERSION_V1,
        requestId = requestId,
        kind = kind,
        limit = 0u,
        offset = 0u,
        totalCount = 0u,
        ok = false,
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
        eof = false,
        sha256Hex = null,
        query = "",
        phoneNumber = "",
        captureMode = FfiAetherRemoteCaptureMode.PHOTO,
        threads = emptyList(),
        items = emptyList(),
        contacts = emptyList(),
        timestampUnix = (System.currentTimeMillis() / 1_000L).coerceAtLeast(0L).toULong(),
    )

    companion object {
        private const val SCHEMA_VERSION_V1: UByte = 1u
        private const val MAX_ID_BYTES = 64
        private const val MAX_SMS_ADDRESS_BYTES = 64
        private const val MAX_SEND_SMS_ADDRESS_BYTES = 48
        private const val MAX_CONTACT_NAME_BYTES = 96
        private const val MAX_SMS_BODY_BYTES = 1024
        private const val MAX_SMS_SNIPPET_BYTES = 256
        private const val MAX_SMS_THREADS = 20
        private const val MAX_SMS_MESSAGES_PER_THREAD = 15
        private const val MAX_SMS_CURSOR_SCAN_ROWS = 2_500
        private const val MAX_DETAIL_BYTES = 160
        private const val MAX_PHOTO_FILE_NAME_BYTES = 255
        private const val MAX_PHOTO_ALBUM_BYTES = 64
        private const val MAX_PHOTO_LIST_ITEMS = 24
        private const val THUMB_MAX_DIM_PX = 160
        private const val THUMB_JPEG_QUALITY = 72
        private const val THUMB_JPEG_FALLBACK_QUALITY = 50
        private const val MAX_THUMB_PER_ITEM_BYTES = 22 * 1024
        private const val MAX_THUMB_AGGREGATE_BYTES = 384 * 1024
        private const val PHOTO_CHUNK_BYTES = 64 * 1024
        private const val PHOTO_CHUNK_PACING_DELAY_MS = 6L
        private const val MAX_PHOTO_FULL_TOTAL_BYTES = 25L * 1024L * 1024L
        private const val MAX_CONTACTS_LIMIT = 50
        private const val MAX_PHONE_NUMBER_BYTES = 48
        const val CAMERA_CAPTURE_CACHE_SUBDIR = "camera_capture"
        private val HEX_CHARS = "0123456789abcdef".toCharArray()
        private val WINDOWS_RESERVED_DEVICE_NAMES = setOf(
            "CON", "PRN", "AUX", "NUL",
            "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
            "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
        )

        fun photosPermissionsToRequest(): Array<String> = when {
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE -> arrayOf(
                Manifest.permission.READ_MEDIA_IMAGES,
                Manifest.permission.READ_MEDIA_VISUAL_USER_SELECTED,
            )
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU -> arrayOf(
                Manifest.permission.READ_MEDIA_IMAGES,
            )
            else -> arrayOf(Manifest.permission.READ_EXTERNAL_STORAGE)
        }

        fun hasPhotosPermission(context: Context): Boolean = when {
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE ->
                hasPermission(context, Manifest.permission.READ_MEDIA_IMAGES) ||
                    hasPermission(context, Manifest.permission.READ_MEDIA_VISUAL_USER_SELECTED)
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU ->
                hasPermission(context, Manifest.permission.READ_MEDIA_IMAGES)
            else -> hasPermission(context, Manifest.permission.READ_EXTERNAL_STORAGE)
        }

        fun hasFullPhotosPermission(context: Context): Boolean = when {
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU ->
                hasPermission(context, Manifest.permission.READ_MEDIA_IMAGES)
            else -> hasPermission(context, Manifest.permission.READ_EXTERNAL_STORAGE)
        }

        fun hasSmsPermission(context: Context): Boolean =
            hasPermission(context, Manifest.permission.READ_SMS) &&
                hasPermission(context, Manifest.permission.SEND_SMS)

        fun hasContactsPermission(context: Context): Boolean =
            hasPermission(context, Manifest.permission.READ_CONTACTS)

        fun hasPermission(context: Context, permission: String): Boolean =
            ContextCompat.checkSelfPermission(context, permission) == PackageManager.PERMISSION_GRANTED

        fun cleanupCameraCacheDir(context: Context, maxAgeMs: Long = 10L * 60L * 1_000L) {
            val dir = File(context.cacheDir, CAMERA_CAPTURE_CACHE_SUBDIR)
            if (!dir.isDirectory) return
            val now = System.currentTimeMillis()
            dir.listFiles()?.forEach { file ->
                if (file.isFile && (maxAgeMs <= 0L || now - file.lastModified() >= maxAgeMs)) {
                    runCatching { file.delete() }
                }
            }
        }

        internal fun sanitizeRequiredId(raw: String, fallback: String): String {
            val sb = StringBuilder(minOf(raw.length, MAX_ID_BYTES))
            var idx = 0
            while (idx < raw.length) {
                val cp = raw.codePointAt(idx)
                idx += Character.charCount(cp)
                if (Character.isWhitespace(cp) ||
                    Character.isSpaceChar(cp) ||
                    Character.getType(cp) == Character.CONTROL.toInt() ||
                    isDisallowedFormatOrBidi(cp)
                ) {
                    continue
                }
                sb.appendCodePoint(cp)
            }
            val truncated = truncateUtf8(sb.toString(), MAX_ID_BYTES)
            return truncated.ifEmpty { truncateUtf8(fallback, MAX_ID_BYTES) }
        }

        internal fun sanitizeSafeFileName(raw: String, fallback: String): String {
            val singleLine = VeloxNotificationListenerService.sanitizeSingleLineUtf8(
                raw,
                MAX_PHOTO_FILE_NAME_BYTES,
            )
            val cleaned = buildString(singleLine.length) {
                for (ch in singleLine) {
                    if (ch in charArrayOf('/', '\\', ':', '*', '?', '"', '<', '>', '|')) {
                        append('_')
                    } else {
                        append(ch)
                    }
                }
            }
                .replace("..", "_")
                .trim { it.isWhitespace() || Character.isSpaceChar(it) }
                .trimEnd { it == '.' || it.isWhitespace() || Character.isSpaceChar(it) }
            val bounded = truncateUtf8(cleaned, MAX_PHOTO_FILE_NAME_BYTES)
                .trim { it.isWhitespace() || Character.isSpaceChar(it) }
                .trimEnd { it == '.' || it.isWhitespace() || Character.isSpaceChar(it) }
            if (bounded.isEmpty()) return fallback
            val safe = if (isWindowsReservedDeviceName(bounded)) {
                truncateUtf8("_$bounded", MAX_PHOTO_FILE_NAME_BYTES)
                    .trim { it.isWhitespace() || Character.isSpaceChar(it) }
                    .trimEnd { it == '.' || it.isWhitespace() || Character.isSpaceChar(it) }
            } else {
                bounded
            }
            return safe.ifEmpty { fallback }
        }

        private fun isWindowsReservedDeviceName(name: String): Boolean {
            if (name.isEmpty()) return false
            val stem = name.substringBefore('.')
                .trimEnd { it.isWhitespace() || Character.isSpaceChar(it) }
                .uppercase(Locale.ROOT)
            return stem in WINDOWS_RESERVED_DEVICE_NAMES
        }

        private fun isUnicodeBlank(text: String): Boolean =
            text.isEmpty() || text.all { it.isWhitespace() || Character.isSpaceChar(it) }

        internal fun sanitizeDialPhoneNumber(raw: String): String? {
            val filtered = buildString(minOf(raw.length, MAX_PHONE_NUMBER_BYTES)) {
                for (ch in raw) {
                    if ((ch in '0'..'9') || ch in charArrayOf('+', '*', '#', '(', ')', ' ', '-')) {
                        append(ch)
                    }
                }
            }.trim()
            if (filtered.isEmpty() || filtered.length > MAX_PHONE_NUMBER_BYTES) return null
            if (!filtered.any { it in '0'..'9' }) return null
            return filtered
        }

        internal fun isValidSendSmsAddress(address: String): Boolean {
            val trimmed = address.trim()
            if (trimmed.isEmpty() || address.toByteArray(Charsets.UTF_8).size > MAX_SEND_SMS_ADDRESS_BYTES) {
                return false
            }
            if (!address.all { (it in '0'..'9') || it == '+' || it == '-' || it == ' ' }) {
                return false
            }
            if (!trimmed.any { it in '0'..'9' }) return false
            if (trimmed.drop(1).any { it == '+' }) return false
            return true
        }

        private fun sanitizeDetail(raw: String): String =
            VeloxNotificationListenerService.sanitizeSingleLineUtf8(raw, MAX_DETAIL_BYTES)

        private fun readUpTo(input: InputStream, buffer: ByteArray, maxBytes: Int): Int {
            var total = 0
            while (total < maxBytes) {
                val read = input.read(buffer, total, maxBytes - total)
                if (read <= 0) break
                total += read
            }
            return total
        }

        private fun bytesToLowerHex(bytes: ByteArray): String {
            val out = CharArray(bytes.size * 2)
            for (i in bytes.indices) {
                val v = bytes[i].toInt() and 0xFF
                out[i * 2] = HEX_CHARS[v ushr 4]
                out[i * 2 + 1] = HEX_CHARS[v and 0x0F]
            }
            return String(out)
        }

        private fun isDisallowedFormatOrBidi(cp: Int): Boolean =
            cp == 0x2028 ||
                cp == 0x2029 ||
                cp == 0x061C ||
                cp == 0x200E ||
                cp == 0x200F ||
                cp in 0x202A..0x202E ||
                cp in 0x2066..0x2069

        private fun truncateUtf8(text: String, maxBytes: Int): String {
            if (text.isEmpty() || maxBytes <= 0) return ""
            if (text.toByteArray(Charsets.UTF_8).size <= maxBytes) return text
            val sb = StringBuilder(minOf(text.length, maxBytes))
            var used = 0
            var idx = 0
            while (idx < text.length) {
                val cp = text.codePointAt(idx)
                val utf8Len = when {
                    cp <= 0x7F -> 1
                    cp <= 0x7FF -> 2
                    cp <= 0xFFFF -> 3
                    else -> 4
                }
                if (used + utf8Len > maxBytes) break
                sb.appendCodePoint(cp)
                used += utf8Len
                idx += Character.charCount(cp)
            }
            return sb.toString()
        }
    }
}
