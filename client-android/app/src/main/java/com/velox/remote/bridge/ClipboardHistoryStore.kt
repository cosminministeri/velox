package com.velox.remote.bridge

import java.security.MessageDigest
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

data class ClipboardHistoryItem(
    val id: Long,
    val text: String,
    val preview: String,
    val fromRemote: Boolean,
    val timestampMs: Long,
    val sourceDevice: String? = null,
) {
    override fun toString(): String =
        "ClipboardHistoryItem(id=$id, fromRemote=$fromRemote, sourceDevice=$sourceDevice, length=${text.length}, timestampMs=$timestampMs)"
}

/**
 * In-memory, session-scoped ring history of recently synced clipboard text items.
 *
 * Security invariants:
 * - Never persisted to disk or SharedPreferences.
 * - Sensitive clips (`EXTRA_IS_SENSITIVE` from password managers) must be filtered out by
 *   [ClipboardSync] before ever reaching [record].
 * - Bounded to [MAX_ITEMS] entries and [MAX_TEXT_BYTES] (64 KiB UTF-8) per entry.
 */
object ClipboardHistoryStore {
    const val MAX_ITEMS = 20
    const val MAX_TEXT_BYTES = 64 * 1024
    const val MAX_PREVIEW_CHARS = 96
    const val MAX_SOURCE_DEVICE_CHARS = 64

    private data class StoredEntry(
        val sha256: String,
        val item: ClipboardHistoryItem,
    )

    private val lock = Any()
    private val entries = ArrayList<StoredEntry>(MAX_ITEMS)
    private var nextId = 1L

    private val _items = MutableStateFlow<List<ClipboardHistoryItem>>(emptyList())
    val items: StateFlow<List<ClipboardHistoryItem>> = _items.asStateFlow()

    /**
     * Records a clipboard text entry, deduplicating by SHA-256 and moving duplicates to the top.
     *
     * Blank strings, strings containing NUL characters, strings whose UTF-8 encoding exceeds
     * [MAX_TEXT_BYTES], or strings that yield an empty sanitized preview are ignored.
     * When a duplicate SHA-256 arrives (e.g. legacy clipboard followed by `ClipboardV2`), a
     * non-blank [sourceDevice] updates the existing entry in place without duplicating it.
     */
    fun record(
        text: String,
        fromRemote: Boolean,
        sourceDevice: String? = null,
    ) {
        if (text.isEmpty() || text.isBlank() || text.indexOf('\u0000') >= 0) return
        // Every UTF-16 char encodes to >= 1 UTF-8 byte; reject oversized inputs before allocating.
        if (text.length > MAX_TEXT_BYTES) return
        val utf8Bytes = text.toByteArray(Charsets.UTF_8)
        if (utf8Bytes.size > MAX_TEXT_BYTES) return

        val preview = sanitizePreview(text)
        if (preview.isEmpty()) return

        val cleanSource = sanitizeSourceDevice(sourceDevice)
        val hash = sha256Hex(utf8Bytes)
        val nowMs = System.currentTimeMillis()

        synchronized(lock) {
            val existingIdx = entries.indexOfFirst { it.sha256 == hash }
            val item = if (existingIdx >= 0) {
                val existing = entries.removeAt(existingIdx).item
                val mergedSource = when {
                    cleanSource != null -> cleanSource
                    existing.fromRemote == fromRemote -> existing.sourceDevice
                    else -> null
                }
                existing.copy(
                    preview = preview,
                    fromRemote = fromRemote,
                    timestampMs = nowMs,
                    sourceDevice = mergedSource,
                )
            } else {
                ClipboardHistoryItem(
                    id = nextId++,
                    text = text,
                    preview = preview,
                    fromRemote = fromRemote,
                    timestampMs = nowMs,
                    sourceDevice = cleanSource,
                )
            }
            entries.add(0, StoredEntry(hash, item))
            while (entries.size > MAX_ITEMS) {
                entries.removeAt(entries.lastIndex)
            }
            _items.value = entries.map { it.item }
        }
    }

    /**
     * Clears all stored clipboard history entries from memory.
     */
    fun clear() {
        synchronized(lock) {
            entries.clear()
            _items.value = emptyList()
        }
    }

    internal fun sanitizeSourceDevice(raw: String?): String? {
        if (raw.isNullOrBlank()) return null
        val sb = StringBuilder(minOf(raw.length, MAX_SOURCE_DEVICE_CHARS))
        var pendingSpace = false
        var i = 0
        val len = raw.length
        while (i < len) {
            val cp = Character.codePointAt(raw, i)
            val charCount = Character.charCount(cp)
            i += charCount
            if (isBidiOrHiddenFormat(cp)) continue
            if (isLineBreakOrWhitespace(cp)) {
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
            val neededUnits = (if (pendingSpace) 1 else 0) + charCount
            if (sb.length + neededUnits > MAX_SOURCE_DEVICE_CHARS) break
            if (pendingSpace) {
                sb.append(' ')
                pendingSpace = false
            }
            sb.appendCodePoint(cp)
        }
        return sb.toString().trim().ifEmpty { null }
    }

    internal fun sanitizePreview(text: String): String {
        val sb = StringBuilder(MAX_PREVIEW_CHARS + 2)
        var pendingSpace = false
        var exceededLimit = false
        var i = 0
        val len = text.length

        while (i < len) {
            val cp = Character.codePointAt(text, i)
            val charCount = Character.charCount(cp)
            i += charCount

            if (isBidiOrHiddenFormat(cp)) {
                continue
            }

            if (isLineBreakOrWhitespace(cp)) {
                if (sb.isNotEmpty()) {
                    pendingSpace = true
                }
                continue
            }

            val cpType = Character.getType(cp)
            if (Character.isISOControl(cp) ||
                cpType == Character.CONTROL.toInt() ||
                cpType == Character.SURROGATE.toInt()
            ) {
                continue
            }

            val neededUnits = (if (pendingSpace) 1 else 0) + charCount
            if (sb.length + neededUnits > MAX_PREVIEW_CHARS) {
                exceededLimit = true
                break
            }

            if (pendingSpace) {
                sb.append(' ')
                pendingSpace = false
            }
            sb.appendCodePoint(cp)
        }

        if (!exceededLimit) {
            return sb.toString()
        }

        // Reserve 1 UTF-16 char for the ellipsis without cutting a surrogate pair in half.
        var cut = sb.length.coerceAtMost(MAX_PREVIEW_CHARS - 1)
        if (cut > 0 && Character.isHighSurrogate(sb[cut - 1])) {
            cut--
        }
        while (cut > 0 && sb[cut - 1] == ' ') {
            cut--
        }
        sb.setLength(cut)
        sb.append('\u2026')
        return sb.toString()
    }

    private fun isLineBreakOrWhitespace(cp: Int): Boolean =
        cp == '\r'.code ||
            cp == '\n'.code ||
            cp == '\t'.code ||
            cp == 0x0085 ||
            cp == 0x2028 ||
            cp == 0x2029 ||
            Character.isWhitespace(cp)

    private fun isBidiOrHiddenFormat(cp: Int): Boolean =
        cp == 0x00AD ||
            cp == 0x061C ||
            cp in 0x200B..0x200F ||
            cp in 0x202A..0x202E ||
            cp in 0x2060..0x2069 ||
            cp == 0xFEFF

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
