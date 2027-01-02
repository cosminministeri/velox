package com.velox.remote.host

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.SystemClock
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import com.velox.remote.MainActivity
import com.velox.remote.R
import com.velox.remote.bridge.PendingCloudFriendRequest
import com.velox.remote.bridge.VeloxPrefs
import com.velox.remote.ffi.FfiException
import com.velox.remote.ffi.VeloxPunchSocketHandle
import com.velox.remote.ffi.decryptWithInboxPrivkeyFfi
import com.velox.remote.ffi.decryptWithSharedSecretFfi
import com.velox.remote.ffi.deriveMutualSecurityCodeFfi
import com.velox.remote.ffi.deriveVeloxId
import com.velox.remote.ffi.discoverPublicIpv6EndpointStunFfi
import com.velox.remote.ffi.encryptToInboxPubkeyFfi
import com.velox.remote.ffi.encryptWithSharedSecretFfi
import com.velox.remote.ffi.encryptWolRelayPayloadFfi
import com.velox.remote.ffi.hashConnectCodeFfi
import com.velox.remote.ffi.normalizeAccessCodeFfi
import com.velox.remote.i18n.I18n
import com.velox.remote.i18n.tr
import com.velox.remote.i18n.trf
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.io.InputStream
import java.net.MalformedURLException
import java.net.URL
import java.net.URLEncoder
import java.security.SecureRandom
import java.util.Locale
import javax.net.ssl.HttpsURLConnection
import kotlin.math.abs
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject

data class CloudPeerSummary(
    val veloxId: String,
    val userTag: String,
    val displayName: String,
    val os: String,
    val online: Boolean,
    val certSha256: String,
    val inboxPubkey: String,
    val inboxOnline: Boolean = online,
)

data class CloudFriendResponseItem(
    val requestId: String,
    val accepted: Boolean,
    val access: String,
    val hostVeloxId: String,
    val hostTag: String,
    val hostName: String,
    val hostOs: String,
    val hostCertSha256: String,
    val hostInboxPubkey: String,
    val grantedSecret: String?,
    val hostLanIp: String?,
    val hostTailscaleIp: String?,
    val hostPubAddr: String?,
    val hostPort: Int,
    val createdAt: Long,
    val hostMacAddress: String? = null,
) {
    override fun toString(): String =
        "CloudFriendResponseItem(requestId=$requestId, accepted=$accepted, hostVeloxId=$hostVeloxId, hostTag=$hostTag)"
}

data class CloudRawPunchItem(
    val punchId: String,
    val fromVeloxId: String,
    val encryptedPayload: String,
    val createdAt: Long,
)

data class CloudRawWolItem(
    val wolId: String,
    val fromVeloxId: String,
    val encryptedPayload: String,
    val createdAt: Long,
)

data class CloudInboxPollResult(
    val friendRequests: List<PendingCloudFriendRequest>,
    val friendResponses: List<CloudFriendResponseItem>,
    val punches: List<CloudRawPunchItem>,
    val needsReregister: Boolean = false,
    val wolRequests: List<CloudRawWolItem> = emptyList(),
)

data class DecryptedConnectCode(
    val veloxId: String,
    val userTag: String?,
    val hostName: String,
    val hostOs: String,
    val certSha256: String,
    val inboxPubkey: String?,
    val lanIp: String?,
    val tailscaleIp: String?,
    val pubAddr: String?,
    val port: Int,
    val pin: String,
    val pubV6: String? = null,
    val macAddress: String? = null,
) {
    /**
     * Ordered direct P2P endpoints (`lanIp`, `tailscaleIp`, 0-hop `pubV6`, `pubAddr`).
     */
    fun directConnectCandidates(): List<String> = CloudSignalingClient.buildDirectConnectCandidates(
        lanIp = lanIp,
        tailscaleIp = tailscaleIp,
        pubV6 = pubV6,
        pubAddr = pubAddr,
        defaultPort = port,
    )

    override fun toString(): String =
        "DecryptedConnectCode(veloxId=$veloxId, hostName=$hostName, hostOs=$hostOs, port=$port)"
}

data class DecryptedPunchPayload(
    val pubAddr: String?,
    val lanIp: String?,
    val tailscaleIp: String?,
    val port: Int,
    val tsUnix: Long,
    val pin: String?,
    val pubV6: String? = null,
) {
    /**
     * Ordered direct P2P endpoints (`lanIp`, `tailscaleIp`, 0-hop `pubV6`, `pubAddr`).
     */
    fun directConnectCandidates(): List<String> = CloudSignalingClient.buildDirectConnectCandidates(
        lanIp = lanIp,
        tailscaleIp = tailscaleIp,
        pubV6 = pubV6,
        pubAddr = pubAddr,
        defaultPort = port,
    )
}

sealed interface CloudRegisterResult {
    data class Ok(val veloxId: String, val userTag: String, val online: Boolean) : CloudRegisterResult
    data class Error(val statusCode: Int, val code: String) : CloudRegisterResult
}

sealed interface CloudSendFriendRequestResult {
    data class Sent(
        val requestId: String,
        val target: CloudPeerSummary,
        val securityCode: String,
    ) : CloudSendFriendRequestResult

    data class Error(
        val code: String,
        val message: String,
    ) : CloudSendFriendRequestResult
}

sealed interface CloudSendFriendResponseResult {
    data object Sent : CloudSendFriendResponseResult
    data object RequestNotFound : CloudSendFriendResponseResult
    data class Error(val statusCode: Int, val code: String) : CloudSendFriendResponseResult
}

/**
 * Zero-knowledge HTTPS client for Velox Global Cloud Signaling (`https://velox-signaling.vercel.app`).
 *
 * Uses native [HttpsURLConnection] on [Dispatchers.IO] with zero extra dependencies, strict HTTPS
 * scheme validation, bounded 64 KiB response reads, no query-param tokens (`X-Velox-Id` and
 * `X-Velox-Token` headers for inbox polling), and E2E X25519 / AES-256-GCM envelopes identical
 * byte-for-byte to the Windows client & host implementations.
 */
object CloudSignalingClient {
    private const val CONNECT_TIMEOUT_MS = 5_000
    private const val READ_TIMEOUT_MS = 6_000
    private const val MAX_RESPONSE_BYTES = 64 * 1024
    private const val DEFAULT_PORT = 47_984
    private const val PUNCH_WAIT_TIMEOUT_MS = 9_000L
    private const val PUNCH_POLL_INTERVAL_MS = 350L
    private const val PUNCH_FRESHNESS_WINDOW_SEC = 60L
    private const val IPV6_STUN_TIMEOUT_MS = 900u
    private const val MAX_WOL_RELAY_ITEMS = 16
    private const val CTX_CONNECT_CODE = "velox-connect-code-v1"
    private const val CTX_PUNCH = "velox-punch-v1"
    private const val CTX_PUNCH_ACK = "velox-punch-ack-v1"
    private const val FRIEND_REQUEST_CHANNEL_ID = "velox_friend_requests"
    private const val CLOUD_FRIEND_NOTIF_BASE_ID = 48_100
    private const val REQUEST_CODE_OPEN_CLOUD_FRIEND = 2001
    private const val LOWER_HEX = "0123456789abcdef"

    private val secureRandom = SecureRandom()

    private data class HttpResult(
        val statusCode: Int,
        val body: String,
    )

    suspend fun register(
        baseUrl: String,
        veloxId: String,
        userTag: String,
        displayName: String,
        certSha256: String,
        inboxPubkey: String,
        ownerToken: String,
        accepting: Boolean,
        os: String = "android",
    ): CloudRegisterResult = withContext(Dispatchers.IO) {
        val cleanBase = VeloxPrefs.normalizeCloudSignalingUrl(baseUrl)
            ?: return@withContext CloudRegisterResult.Error(0, "invalid_url")
        val cleanId = veloxId.trim().uppercase(Locale.US)
        val cleanTag = VeloxPrefs.sanitizeUserTag(userTag)
            ?: return@withContext CloudRegisterResult.Error(0, "invalid_tag")
        val cleanCert = certSha256.trim().lowercase(Locale.US)
        if (cleanCert.length != 64) {
            return@withContext CloudRegisterResult.Error(0, "invalid_cert")
        }
        val cleanPub = VeloxPrefs.sanitizeInboxKeyB64(inboxPubkey)
            ?: return@withContext CloudRegisterResult.Error(0, "invalid_pubkey")
        val cleanName = VeloxPrefs.sanitizeDisplayText(displayName, 48)
            ?: cleanTag.substringBefore('#')

        val payload = JSONObject()
            .put("velox_id", cleanId)
            .put("user_tag", cleanTag)
            .put("display_name", cleanName)
            .put("os", os.trim().lowercase(Locale.US).ifEmpty { "android" })
            .put("cert_sha256", cleanCert)
            .put("inbox_pubkey", cleanPub)
            .put("owner_token", ownerToken.trim())
            .put("accepting", accepting)

        val res = postJson("$cleanBase/api/v1/register", payload)
            ?: return@withContext CloudRegisterResult.Error(0, "network_error")
        val obj = parseJsonObjectSafe(res.body)
        if (res.statusCode in 200..299 && obj?.optBoolean("ok", false) == true) {
            CloudRegisterResult.Ok(
                veloxId = obj.optString("velox_id", cleanId).trim().uppercase(Locale.US),
                userTag = obj.optString("user_tag", cleanTag).trim(),
                online = obj.optBoolean("online", accepting),
            )
        } else {
            val errCode = obj?.optNonNullString("error") ?: "http_${res.statusCode}"
            CloudRegisterResult.Error(res.statusCode, errCode)
        }
    }

    suspend fun unregister(
        baseUrl: String,
        veloxId: String,
        ownerToken: String,
    ): Boolean = withContext(Dispatchers.IO) {
        val cleanBase = VeloxPrefs.normalizeCloudSignalingUrl(baseUrl) ?: return@withContext false
        val cleanId = veloxId.trim().uppercase(Locale.US)
        if (cleanId.isEmpty() || ownerToken.isBlank()) return@withContext false

        val payload = JSONObject()
            .put("velox_id", cleanId)
            .put("owner_token", ownerToken.trim())

        val res = postJson("$cleanBase/api/v1/unregister", payload) ?: return@withContext false
        if (res.statusCode !in 200..299) return@withContext false
        parseJsonObjectSafe(res.body)?.optBoolean("ok", false) == true
    }

    suspend fun search(
        baseUrl: String,
        query: String,
    ): List<CloudPeerSummary> = withContext(Dispatchers.IO) {
        val cleanBase = VeloxPrefs.normalizeCloudSignalingUrl(baseUrl) ?: return@withContext emptyList()
        val trimmed = query.trim()
        if (trimmed.length < 3 || trimmed.length > 40) return@withContext emptyList()
        val encoded = try {
            URLEncoder.encode(trimmed, Charsets.UTF_8.name())
        } catch (_: RuntimeException) {
            return@withContext emptyList()
        }
        val res = getJson("$cleanBase/api/v1/search?q=$encoded") ?: return@withContext emptyList()
        if (res.statusCode !in 200..299) return@withContext emptyList()
        val obj = parseJsonObjectSafe(res.body) ?: return@withContext emptyList()
        if (!obj.optBoolean("ok", false)) return@withContext emptyList()
        val arr = obj.optJSONArray("results") ?: return@withContext emptyList()
        val out = ArrayList<CloudPeerSummary>(minOf(arr.length(), 16))
        val seen = HashSet<String>()
        for (i in 0 until minOf(arr.length(), 16)) {
            val item = parsePeerSummary(arr.optJSONObject(i)) ?: continue
            if (seen.add(item.veloxId)) {
                out.add(item)
            }
        }
        out
    }

    suspend fun fetchPresence(
        baseUrl: String,
        veloxId: String,
        ownerToken: String,
        peerIds: List<String>,
    ): Map<String, CloudPeerSummary> = withContext(Dispatchers.IO) {
        val cleanBase = VeloxPrefs.normalizeCloudSignalingUrl(baseUrl) ?: return@withContext emptyMap()
        val cleanId = veloxId.trim().uppercase(Locale.US)
        val normalizedPeers = peerIds
            .mapNotNull { raw -> raw.trim().uppercase(Locale.US).takeIf { it.isNotEmpty() } }
            .distinct()
            .take(32)
        if (cleanId.isEmpty() || ownerToken.isBlank() || normalizedPeers.isEmpty()) {
            return@withContext emptyMap()
        }

        val idArray = JSONArray()
        for (id in normalizedPeers) {
            idArray.put(id)
        }
        val payload = JSONObject()
            .put("velox_id", cleanId)
            .put("owner_token", ownerToken.trim())
            .put("peer_ids", idArray)

        val res = postJson("$cleanBase/api/v1/presence", payload) ?: return@withContext emptyMap()
        if (res.statusCode !in 200..299) return@withContext emptyMap()
        val obj = parseJsonObjectSafe(res.body) ?: return@withContext emptyMap()
        if (!obj.optBoolean("ok", false)) return@withContext emptyMap()
        val statuses = obj.optJSONObject("statuses") ?: return@withContext emptyMap()

        val out = LinkedHashMap<String, CloudPeerSummary>()
        val keys = statuses.keys()
        while (keys.hasNext()) {
            val key = keys.next()
            val summary = parsePeerSummary(statuses.optJSONObject(key)) ?: continue
            out[summary.veloxId] = summary
        }
        out
    }

    suspend fun sendFriendRequest(
        baseUrl: String,
        fromVeloxId: String,
        fromCertSha256: String,
        ownerToken: String,
        targetTag: String,
        targetPeer: CloudPeerSummary? = null,
        proposedSecret: String,
        lanIp: String? = null,
        tailscaleIp: String? = null,
        pubAddr: String? = null,
        port: Int = DEFAULT_PORT,
    ): CloudSendFriendRequestResult = withContext(Dispatchers.IO) {
        val cleanBase = VeloxPrefs.normalizeCloudSignalingUrl(baseUrl)
            ?: return@withContext CloudSendFriendRequestResult.Error("invalid_url", tr("URL Cloud Signaling non valido."))
        val cleanFromId = fromVeloxId.trim().uppercase(Locale.US)
        val cleanFromCert = fromCertSha256.trim().lowercase(Locale.US)
        val cleanTargetTag = VeloxPrefs.sanitizeUserTag(targetTag)
            ?: return@withContext CloudSendFriendRequestResult.Error("invalid_tag", tr("Formato Tag non valido (usa Nome#12345)."))

        val resolvedTarget = targetPeer ?: run {
            val matches = search(cleanBase, cleanTargetTag)
            matches.firstOrNull { it.userTag.equals(cleanTargetTag, ignoreCase = true) }
        } ?: return@withContext CloudSendFriendRequestResult.Error(
            "target_not_found",
            trf("%s non trovato nella directory globale.", cleanTargetTag),
        )

        val cleanTargetId = resolvedTarget.veloxId.trim().uppercase(Locale.US)
        if (cleanTargetId == cleanFromId) {
            return@withContext CloudSendFriendRequestResult.Error("cannot_add_self", tr("Non puoi aggiungere te stesso."))
        }
        val cleanTargetPubkey = VeloxPrefs.sanitizeInboxKeyB64(resolvedTarget.inboxPubkey)
            ?: return@withContext CloudSendFriendRequestResult.Error(
                "invalid_target_pubkey",
                tr("Chiave pubblica destinatario non valida."),
            )

        val requestId = generateRandomHexId(16)
        val innerJson = JSONObject()
            .put("proposed_secret", proposedSecret)
            .put("lan_ip", lanIp?.trim()?.takeIf { it.isNotEmpty() } ?: JSONObject.NULL)
            .put("tailscale_ip", tailscaleIp?.trim()?.takeIf { it.isNotEmpty() } ?: JSONObject.NULL)
            .put("pub_addr", pubAddr?.trim()?.takeIf { it.isNotEmpty() } ?: JSONObject.NULL)
            .put("port", port.coerceIn(1, 65_535))
            .toString()

        // Exact AAD byte-for-byte identical to Windows: "fr:$fromId:$targetId:$requestId"
        val aad = "fr:$cleanFromId:$cleanTargetId:$requestId"
        val encryptedB64 = try {
            encryptToInboxPubkeyFfi(cleanTargetPubkey, aad, innerJson)
        } catch (e: FfiException) {
            return@withContext CloudSendFriendRequestResult.Error(
                "crypto_error",
                trf("Errore cifratura richiesta: %s", e.message ?: "FFI"),
            )
        } catch (_: LinkageError) {
            return@withContext CloudSendFriendRequestResult.Error("native_unavailable", tr("Core nativo non pronto."))
        } catch (_: RuntimeException) {
            return@withContext CloudSendFriendRequestResult.Error("crypto_error", tr("Errore cifratura richiesta."))
        }

        val body = JSONObject()
            .put("request_id", requestId)
            .put("from_velox_id", cleanFromId)
            .put("owner_token", ownerToken.trim())
            .put("target_tag", resolvedTarget.userTag)
            .put("encrypted_payload", encryptedB64)

        val res = postJson("$cleanBase/api/v1/friend-request", body)
            ?: return@withContext CloudSendFriendRequestResult.Error(
                "network_error",
                tr("Impossibile contattare il server Cloud Velox."),
            )
        val obj = parseJsonObjectSafe(res.body)
        if (res.statusCode !in 200..299 || obj?.optBoolean("ok", false) != true) {
            val errCode = obj?.optNonNullString("error") ?: "http_${res.statusCode}"
            val friendly = when (errCode) {
                "target_not_found" -> trf("%s non trovato nella directory globale.", cleanTargetTag)
                "cannot_add_self" -> tr("Non puoi aggiungere te stesso.")
                "rate_limited" -> tr("Troppi tentativi: attendi un minuto.")
                "peer_not_registered", "unauthorized" -> tr("Registrazione cloud in aggiornamento: riprova tra un istante.")
                else -> trf("Invio richiesta non riuscito (%s).", errCode)
            }
            return@withContext CloudSendFriendRequestResult.Error(errCode, friendly)
        }

        val confirmedTarget = parsePeerSummary(obj.optJSONObject("target")) ?: resolvedTarget
        val secCode = try {
            deriveMutualSecurityCodeFfi(cleanFromCert, confirmedTarget.certSha256)
        } catch (_: LinkageError) {
            ""
        } catch (_: RuntimeException) {
            ""
        }

        CloudSendFriendRequestResult.Sent(
            requestId = requestId,
            target = confirmedTarget,
            securityCode = secCode,
        )
    }

    suspend fun sendFriendResponse(
        baseUrl: String,
        hostVeloxId: String,
        ownerToken: String,
        requestId: String,
        fromVeloxId: String,
        fromInboxPubkey: String,
        accepted: Boolean,
        access: String = "ask_approval",
        grantedSecret: String? = null,
        lanIp: String? = null,
        tailscaleIp: String? = null,
        pubAddr: String? = null,
        port: Int = DEFAULT_PORT,
    ): CloudSendFriendResponseResult = withContext(Dispatchers.IO) {
        val cleanBase = VeloxPrefs.normalizeCloudSignalingUrl(baseUrl)
            ?: return@withContext CloudSendFriendResponseResult.Error(0, "invalid_url")
        val cleanHostId = hostVeloxId.trim().uppercase(Locale.US)
        val cleanFromId = fromVeloxId.trim().uppercase(Locale.US)
        val cleanReqId = requestId.trim()
        if (cleanHostId.isEmpty() || cleanFromId.isEmpty() || cleanReqId.isEmpty()) {
            return@withContext CloudSendFriendResponseResult.Error(0, "invalid_request")
        }

        val normalizedAccess = when (access.trim().lowercase(Locale.US)) {
            "unattended", "view_only", "ask_approval" -> access.trim().lowercase(Locale.US)
            else -> "ask_approval"
        }

        val encryptedPayload = if (accepted) {
            val cleanSecret = grantedSecret?.trim()?.takeIf { it.isNotEmpty() }
                ?: return@withContext CloudSendFriendResponseResult.Error(0, "missing_secret")
            val cleanFromPub = VeloxPrefs.sanitizeInboxKeyB64(fromInboxPubkey)
                ?: return@withContext CloudSendFriendResponseResult.Error(0, "invalid_pubkey")
            val innerJson = JSONObject()
                .put("granted_secret", cleanSecret)
                .put("lan_ip", lanIp?.trim()?.takeIf { it.isNotEmpty() } ?: JSONObject.NULL)
                .put("tailscale_ip", tailscaleIp?.trim()?.takeIf { it.isNotEmpty() } ?: JSONObject.NULL)
                .put("pub_addr", pubAddr?.trim()?.takeIf { it.isNotEmpty() } ?: JSONObject.NULL)
                .put("port", port.coerceIn(1, 65_535))
                .toString()
            // Exact AAD byte-for-byte identical to Windows: "fresp:$hostId:$fromId:$requestId"
            val aad = "fresp:$cleanHostId:$cleanFromId:$cleanReqId"
            try {
                encryptToInboxPubkeyFfi(cleanFromPub, aad, innerJson)
            } catch (_: FfiException) {
                return@withContext CloudSendFriendResponseResult.Error(0, "crypto_error")
            } catch (_: LinkageError) {
                return@withContext CloudSendFriendResponseResult.Error(0, "native_unavailable")
            } catch (_: RuntimeException) {
                return@withContext CloudSendFriendResponseResult.Error(0, "crypto_error")
            }
        } else {
            ""
        }

        val body = JSONObject()
            .put("request_id", cleanReqId)
            .put("velox_id", cleanHostId)
            .put("owner_token", ownerToken.trim())
            .put("from_velox_id", cleanFromId)
            .put("accepted", accepted)
            .put("access", normalizedAccess)
            .put("encrypted_payload", encryptedPayload)

        val res = postJson("$cleanBase/api/v1/friend-response", body)
            ?: return@withContext CloudSendFriendResponseResult.Error(0, "network_error")
        val obj = parseJsonObjectSafe(res.body)
        if (res.statusCode in 200..299 && obj?.optBoolean("ok", false) == true) {
            return@withContext CloudSendFriendResponseResult.Sent
        }
        val errCode = obj?.optNonNullString("error") ?: "http_${res.statusCode}"
        if (res.statusCode == 404 && errCode.equals("request_not_found", ignoreCase = true)) {
            return@withContext CloudSendFriendResponseResult.RequestNotFound
        }
        CloudSendFriendResponseResult.Error(res.statusCode, errCode)
    }

    suspend fun pollInbox(
        baseUrl: String,
        veloxId: String,
        ownerToken: String,
        myCertSha256: String,
        myInboxPrivkeyB64: String,
        context: Context? = null,
    ): CloudInboxPollResult? = withContext(Dispatchers.IO) {
        val cleanBase = VeloxPrefs.normalizeCloudSignalingUrl(baseUrl) ?: return@withContext null
        val cleanMyId = veloxId.trim().uppercase(Locale.US)
        val cleanMyCert = myCertSha256.trim().lowercase(Locale.US)
        val cleanPriv = myInboxPrivkeyB64.trim()
        if (cleanMyId.isEmpty() || ownerToken.isBlank() || cleanMyCert.length != 64 || cleanPriv.isEmpty()) {
            return@withContext null
        }

        val headers = mapOf(
            "X-Velox-Id" to cleanMyId,
            "X-Velox-Token" to ownerToken.trim(),
        )
        val res = getJson("$cleanBase/api/v1/inbox", headers) ?: return@withContext null
        if (res.statusCode == 404) {
            return@withContext CloudInboxPollResult(
                friendRequests = emptyList(),
                friendResponses = emptyList(),
                punches = emptyList(),
                needsReregister = true,
            )
        }
        if (res.statusCode !in 200..299) return@withContext null
        val obj = parseJsonObjectSafe(res.body) ?: return@withContext null
        if (!obj.optBoolean("ok", false)) return@withContext null

        // 1. Decrypt incoming friend_requests
        val reqList = ArrayList<PendingCloudFriendRequest>()
        val rawReqs = obj.optJSONArray("friend_requests")
        if (rawReqs != null) {
            for (i in 0 until minOf(rawReqs.length(), 32)) {
                val item = rawReqs.optJSONObject(i) ?: continue
                val reqId = item.optNonNullString("request_id") ?: continue
                val fromId = item.optNonNullString("from_velox_id")?.uppercase(Locale.US) ?: continue
                if (fromId == cleanMyId) continue
                val fromTag = VeloxPrefs.sanitizeUserTag(item.optNonNullString("from_tag")) ?: continue
                val fromName = VeloxPrefs.sanitizeDisplayText(item.optNonNullString("from_name"), 64) ?: fromTag
                val fromOs = VeloxPrefs.sanitizeDisplayText(item.optNonNullString("from_os"), 24)
                    ?.lowercase(Locale.US) ?: "windows"
                val fromCert = item.optNonNullString("from_cert_sha256")?.lowercase(Locale.US)
                    ?.takeIf { it.length == 64 } ?: continue
                val fromPub = VeloxPrefs.sanitizeInboxKeyB64(item.optNonNullString("from_inbox_pubkey")) ?: continue
                val encPayload = item.optNonNullString("encrypted_payload") ?: continue
                val createdAt = item.optLong("created_at", 0L).coerceAtLeast(0L)

                val aad = "fr:$fromId:$cleanMyId:$reqId"
                val decryptedJson = try {
                    decryptWithInboxPrivkeyFfi(cleanPriv, aad, encPayload)
                } catch (_: FfiException) {
                    continue
                } catch (_: LinkageError) {
                    continue
                } catch (_: RuntimeException) {
                    continue
                }
                val inner = parseJsonObjectSafe(decryptedJson) ?: continue
                val proposedSecret = inner.optNonNullString("proposed_secret") ?: continue
                val port = inner.optInt("port", DEFAULT_PORT).takeIf { it in 1..65_535 } ?: DEFAULT_PORT
                val secCode = try {
                    deriveMutualSecurityCodeFfi(cleanMyCert, fromCert)
                } catch (_: LinkageError) {
                    ""
                } catch (_: RuntimeException) {
                    ""
                }

                reqList.add(
                    PendingCloudFriendRequest(
                        requestId = reqId,
                        fromVeloxId = fromId,
                        fromTag = fromTag,
                        fromName = fromName,
                        fromOs = fromOs,
                        fromCertSha256 = fromCert,
                        fromInboxPubkey = fromPub,
                        securityCode = secCode,
                        proposedSecret = proposedSecret,
                        fromLanIp = inner.optNonNullString("lan_ip"),
                        fromTailscaleIp = inner.optNonNullString("tailscale_ip"),
                        fromPubAddr = inner.optNonNullString("pub_addr"),
                        fromPort = port,
                        createdAt = createdAt,
                    ),
                )
            }
        }

        // 2. Decrypt incoming friend_responses
        val respList = ArrayList<CloudFriendResponseItem>()
        val rawResps = obj.optJSONArray("friend_responses")
        if (rawResps != null) {
            for (i in 0 until minOf(rawResps.length(), 32)) {
                val item = rawResps.optJSONObject(i) ?: continue
                val reqId = item.optNonNullString("request_id") ?: continue
                val accepted = item.optBoolean("accepted", false)
                val access = item.optNonNullString("access")?.lowercase(Locale.US) ?: "ask_approval"
                val hostId = item.optNonNullString("host_velox_id")?.uppercase(Locale.US) ?: continue
                val hostTag = VeloxPrefs.sanitizeUserTag(item.optNonNullString("host_tag")) ?: hostId
                val hostName = VeloxPrefs.sanitizeDisplayText(item.optNonNullString("host_name"), 64) ?: hostTag
                val hostOs = VeloxPrefs.sanitizeDisplayText(item.optNonNullString("host_os"), 24)
                    ?.lowercase(Locale.US) ?: "windows"
                val hostCert = item.optNonNullString("host_cert_sha256")?.lowercase(Locale.US)
                    ?.takeIf { it.length == 64 } ?: continue
                val hostPub = VeloxPrefs.sanitizeInboxKeyB64(item.optNonNullString("host_inbox_pubkey")).orEmpty()
                val createdAt = item.optLong("created_at", 0L).coerceAtLeast(0L)

                if (accepted) {
                    val encPayload = item.optNonNullString("encrypted_payload") ?: continue
                    val aad = "fresp:$hostId:$cleanMyId:$reqId"
                    val decryptedJson = try {
                        decryptWithInboxPrivkeyFfi(cleanPriv, aad, encPayload)
                    } catch (_: FfiException) {
                        continue
                    } catch (_: LinkageError) {
                        continue
                    } catch (_: RuntimeException) {
                        continue
                    }
                    val inner = parseJsonObjectSafe(decryptedJson) ?: continue
                    val grantedSecret = inner.optNonNullString("granted_secret") ?: continue
                    val port = inner.optInt("port", DEFAULT_PORT).takeIf { it in 1..65_535 } ?: DEFAULT_PORT
                    val hostMac = VeloxPrefs.normalizeMacAddress(inner.optNonNullString("mac"))
                    respList.add(
                        CloudFriendResponseItem(
                            requestId = reqId,
                            accepted = true,
                            access = access,
                            hostVeloxId = hostId,
                            hostTag = hostTag,
                            hostName = hostName,
                            hostOs = hostOs,
                            hostCertSha256 = hostCert,
                            hostInboxPubkey = hostPub,
                            grantedSecret = grantedSecret,
                            hostLanIp = inner.optNonNullString("lan_ip"),
                            hostTailscaleIp = inner.optNonNullString("tailscale_ip"),
                            hostPubAddr = inner.optNonNullString("pub_addr"),
                            hostPort = port,
                            createdAt = createdAt,
                            hostMacAddress = hostMac,
                        ),
                    )
                } else {
                    respList.add(
                        CloudFriendResponseItem(
                            requestId = reqId,
                            accepted = false,
                            access = access,
                            hostVeloxId = hostId,
                            hostTag = hostTag,
                            hostName = hostName,
                            hostOs = hostOs,
                            hostCertSha256 = hostCert,
                            hostInboxPubkey = hostPub,
                            grantedSecret = null,
                            hostLanIp = null,
                            hostTailscaleIp = null,
                            hostPubAddr = null,
                            hostPort = DEFAULT_PORT,
                            createdAt = createdAt,
                        ),
                    )
                }
            }
        }

        // 3. Parse raw incoming punches & remote WoL relay requests (punch_acks use GET /api/v1/punch-ack)
        val punches = parseRawPunchList(obj.optJSONArray("punches"))
        val wolRequests = parseRawWolList(obj.optJSONArray("wol_requests"))
        if (wolRequests.isNotEmpty()) {
            AndroidFriendInbox.dispatchWolRequestsIfReady(cleanMyId, wolRequests, context)
        }

        CloudInboxPollResult(
            friendRequests = reqList,
            friendResponses = respList,
            punches = punches,
            needsReregister = false,
            wolRequests = wolRequests,
        )
    }

    suspend fun ackResponses(
        baseUrl: String,
        veloxId: String,
        ownerToken: String,
        responseIds: List<String>,
    ): Boolean = withContext(Dispatchers.IO) {
        val cleanBase = VeloxPrefs.normalizeCloudSignalingUrl(baseUrl) ?: return@withContext false
        val cleanId = veloxId.trim().uppercase(Locale.US)
        val ids = responseIds.mapNotNull { it.trim().takeIf { s -> s.isNotEmpty() } }.distinct()
        if (cleanId.isEmpty() || ownerToken.isBlank() || ids.isEmpty()) return@withContext true

        val arr = JSONArray()
        for (id in ids) arr.put(id)
        val body = JSONObject()
            .put("velox_id", cleanId)
            .put("owner_token", ownerToken.trim())
            .put("response_ids", arr)

        val res = postJson("$cleanBase/api/v1/inbox-ack", body) ?: return@withContext false
        if (res.statusCode !in 200..299) return@withContext false
        parseJsonObjectSafe(res.body)?.optBoolean("ok", false) == true
    }

    suspend fun publishConnectCode(
        baseUrl: String,
        veloxId: String,
        ownerToken: String,
        userTag: String?,
        hostName: String,
        hostOs: String,
        certSha256: String,
        lanIp: String?,
        tailscaleIp: String?,
        pubAddr: String?,
        port: Int,
        pin: String,
    ): Boolean = withContext(Dispatchers.IO) {
        val cleanBase = VeloxPrefs.normalizeCloudSignalingUrl(baseUrl) ?: return@withContext false
        val cleanId = veloxId.trim().uppercase(Locale.US)
        val cleanCert = certSha256.trim().lowercase(Locale.US)
        if (cleanId.isEmpty() || ownerToken.isBlank() || cleanCert.length != 64) {
            return@withContext false
        }
        val normalizedPin = try {
            normalizeAccessCodeFfi(pin)
        } catch (_: LinkageError) {
            null
        } catch (_: RuntimeException) {
            null
        } ?: return@withContext false

        val codeHash = try {
            hashConnectCodeFfi(normalizedPin).trim().lowercase(Locale.US)
        } catch (_: LinkageError) {
            return@withContext false
        } catch (_: RuntimeException) {
            return@withContext false
        }
        if (codeHash.length != 64) return@withContext false

        val cleanPort = port.coerceIn(1, 65_535)
        val pubV6 = discoverPublicIpv6BestEffort(cleanPort)
        val cleanName = VeloxPrefs.sanitizeDisplayText(hostName, 64) ?: "Velox Android"
        val cleanTag = VeloxPrefs.sanitizeUserTag(userTag)
        val innerObj = JSONObject()
            .put("velox_id", cleanId)
            .put("user_tag", cleanTag ?: JSONObject.NULL)
            .put("host_name", cleanName)
            .put("host_os", hostOs.trim().lowercase(Locale.US).ifEmpty { "android" })
            .put("cert_sha256", cleanCert)
            .put("lan_ip", lanIp?.trim()?.takeIf { it.isNotEmpty() } ?: JSONObject.NULL)
            .put("tailscale_ip", tailscaleIp?.trim()?.takeIf { it.isNotEmpty() } ?: JSONObject.NULL)
            .put("pub_addr", pubAddr?.trim()?.takeIf { it.isNotEmpty() } ?: JSONObject.NULL)
            .put("port", cleanPort)
            .put("pin", normalizedPin)
        if (pubV6 != null) {
            innerObj.put("pub_v6", pubV6)
        }
        val innerJson = innerObj.toString()

        val encryptedPayload = try {
            encryptWithSharedSecretFfi(normalizedPin, CTX_CONNECT_CODE, codeHash, innerJson)
        } catch (_: FfiException) {
            return@withContext false
        } catch (_: LinkageError) {
            return@withContext false
        } catch (_: RuntimeException) {
            return@withContext false
        }

        val body = JSONObject()
            .put("velox_id", cleanId)
            .put("owner_token", ownerToken.trim())
            .put("code_hash", codeHash)
            .put("encrypted_payload", encryptedPayload)

        val res = postJson("$cleanBase/api/v1/connect-code", body) ?: return@withContext false
        if (res.statusCode !in 200..299) return@withContext false
        parseJsonObjectSafe(res.body)?.optBoolean("ok", false) == true
    }

    suspend fun lookupConnectCode(
        baseUrl: String,
        pin: String,
    ): DecryptedConnectCode? = withContext(Dispatchers.IO) {
        val cleanBase = VeloxPrefs.normalizeCloudSignalingUrl(baseUrl) ?: return@withContext null
        val normalizedPin = try {
            normalizeAccessCodeFfi(pin)
        } catch (_: LinkageError) {
            null
        } catch (_: RuntimeException) {
            null
        } ?: return@withContext null

        val codeHash = try {
            hashConnectCodeFfi(normalizedPin).trim().lowercase(Locale.US)
        } catch (_: LinkageError) {
            return@withContext null
        } catch (_: RuntimeException) {
            return@withContext null
        }
        if (codeHash.length != 64) return@withContext null

        val res = getJson("$cleanBase/api/v1/connect-code?hash=$codeHash") ?: return@withContext null
        if (res.statusCode !in 200..299) return@withContext null
        val root = parseJsonObjectSafe(res.body) ?: return@withContext null
        if (!root.optBoolean("ok", false)) return@withContext null
        val entry = root.optJSONObject("entry") ?: return@withContext null
        val encPayload = entry.optNonNullString("encrypted_payload") ?: return@withContext null
        val outerInboxPub = VeloxPrefs.sanitizeInboxKeyB64(entry.optNonNullString("inbox_pubkey"))

        val decryptedJson = try {
            decryptWithSharedSecretFfi(normalizedPin, CTX_CONNECT_CODE, codeHash, encPayload)
        } catch (_: FfiException) {
            return@withContext null
        } catch (_: LinkageError) {
            return@withContext null
        } catch (_: RuntimeException) {
            return@withContext null
        }

        val inner = parseJsonObjectSafe(decryptedJson) ?: return@withContext null
        val veloxId = inner.optNonNullString("velox_id")?.uppercase(Locale.US) ?: return@withContext null
        val cert = inner.optNonNullString("cert_sha256")?.lowercase(Locale.US)
            ?.takeIf { it.length == 64 } ?: return@withContext null
        val innerPin = inner.optNonNullString("pin") ?: return@withContext null
        val normalizedInnerPin = try {
            normalizeAccessCodeFfi(innerPin)
        } catch (_: RuntimeException) {
            null
        } ?: innerPin
        if (!normalizedInnerPin.equals(normalizedPin, ignoreCase = true)) {
            return@withContext null
        }
        val hostName = VeloxPrefs.sanitizeDisplayText(inner.optNonNullString("host_name"), 64) ?: veloxId
        val hostOs = VeloxPrefs.sanitizeDisplayText(inner.optNonNullString("host_os"), 24)
            ?.lowercase(Locale.US) ?: "windows"
        val port = inner.optInt("port", DEFAULT_PORT).takeIf { it in 1..65_535 } ?: DEFAULT_PORT

        val safePubV6 = inner.optNonNullString("pub_v6")?.takeIf { isSafePunchTargetAddr(it) }
        val safeMac = VeloxPrefs.normalizeMacAddress(inner.optNonNullString("mac"))
        DecryptedConnectCode(
            veloxId = veloxId,
            userTag = VeloxPrefs.sanitizeUserTag(inner.optNonNullString("user_tag")),
            hostName = hostName,
            hostOs = hostOs,
            certSha256 = cert,
            inboxPubkey = outerInboxPub,
            lanIp = inner.optNonNullString("lan_ip"),
            tailscaleIp = inner.optNonNullString("tailscale_ip"),
            pubAddr = inner.optNonNullString("pub_addr"),
            port = port,
            pin = normalizedPin,
            pubV6 = safePubV6,
            macAddress = safeMac,
        )
    }

    /**
     * Coordinates zero-knowledge E2E UDP hole-punching from this client to `targetId`:
     * 1. Encrypts our STUN public address (`punchSocket.publicAddr()`) with `"velox-punch-v1"` and
     *    exact AAD `"$fromId:$targetId:$punchId"`.
     * 2. Sends `POST /api/v1/punch`.
     * 3. Polls dedicated `GET /api/v1/punch-ack?punch_id={punchId}` for matching ack up to 9s.
     * 4. Verifies `ack.punchId == punchId && ack.fromVeloxId.equals(targetId, ignoreCase = true)`,
     *    decrypts host's `"velox-punch-ack-v1"` with AAD `"$targetId:$fromId:$punchId"`, validates
     *    strict ±60s freshness and literal IP safety, fires `punchSocket.sendPunchBurst(hostPubAddr)`,
     *    and returns `hostPubAddr`.
     */
    suspend fun performClientCloudPunch(
        baseUrl: String,
        fromId: String,
        ownerToken: String,
        targetId: String,
        sharedSecret: String,
        punchSocket: VeloxPunchSocketHandle,
        pinOpt: String? = null,
        lanIp: String? = null,
        tailscaleIp: String? = null,
    ): String? = withContext(Dispatchers.IO) {
        val cleanBase = VeloxPrefs.normalizeCloudSignalingUrl(baseUrl) ?: return@withContext null
        val cleanFromId = fromId.trim().uppercase(Locale.US)
        val cleanTargetId = targetId.trim().uppercase(Locale.US)
        val cleanSecret = sharedSecret.trim()
        if (cleanFromId.isEmpty() || cleanTargetId.isEmpty() || cleanSecret.isEmpty() || ownerToken.isBlank()) {
            return@withContext null
        }

        val myPubAddr = try {
            punchSocket.publicAddr().trim()
        } catch (_: RuntimeException) {
            return@withContext null
        }
        val localPort = try {
            punchSocket.localPort().toInt()
        } catch (_: RuntimeException) {
            DEFAULT_PORT
        }
        if (myPubAddr.isEmpty()) return@withContext null

        val punchId = generateRandomHexId(12)
        val nowUnix = System.currentTimeMillis() / 1_000L
        val cleanLocalPort = localPort.coerceIn(1, 65_535)
        val myPubV6 = discoverPublicIpv6BestEffort(cleanLocalPort)
        val innerObj = JSONObject()
            .put("pub_addr", myPubAddr)
            .put("lan_ip", lanIp?.trim()?.takeIf { it.isNotEmpty() } ?: JSONObject.NULL)
            .put("tailscale_ip", tailscaleIp?.trim()?.takeIf { it.isNotEmpty() } ?: JSONObject.NULL)
            .put("port", cleanLocalPort)
            .put("ts_unix", nowUnix)
            .put("pin", pinOpt?.trim()?.takeIf { it.isNotEmpty() } ?: JSONObject.NULL)
        if (myPubV6 != null) {
            innerObj.put("pub_v6", myPubV6)
        }
        val innerJson = innerObj.toString()

        // Exact AAD byte-for-byte identical to Windows: "$fromVeloxId:$targetVeloxId:$punchId"
        val punchAad = "$cleanFromId:$cleanTargetId:$punchId"
        val encryptedPunch = try {
            encryptWithSharedSecretFfi(cleanSecret, CTX_PUNCH, punchAad, innerJson)
        } catch (_: FfiException) {
            return@withContext null
        } catch (_: LinkageError) {
            return@withContext null
        } catch (_: RuntimeException) {
            return@withContext null
        }

        val postBody = JSONObject()
            .put("punch_id", punchId)
            .put("from_velox_id", cleanFromId)
            .put("owner_token", ownerToken.trim())
            .put("target_velox_id", cleanTargetId)
            .put("encrypted_payload", encryptedPunch)

        val postRes = postJson("$cleanBase/api/v1/punch", postBody) ?: return@withContext null
        if (postRes.statusCode !in 200..299 ||
            parseJsonObjectSafe(postRes.body)?.optBoolean("ok", false) != true
        ) {
            return@withContext null
        }

        val headers = mapOf(
            "X-Velox-Id" to cleanFromId,
            "X-Velox-Token" to ownerToken.trim(),
        )
        val ackUrl = "$cleanBase/api/v1/punch-ack?punch_id=$punchId"
        val ackAad = "$cleanTargetId:$cleanFromId:$punchId"
        val deadlineMs = SystemClock.elapsedRealtime() + PUNCH_WAIT_TIMEOUT_MS

        while (SystemClock.elapsedRealtime() < deadlineMs) {
            val res = getJson(ackUrl, headers)
            if (res != null) {
                if (res.statusCode == 401 || res.statusCode == 403) {
                    return@withContext null
                }
                if (res.statusCode in 200..299) {
                    val obj = parseJsonObjectSafe(res.body)
                    val ackItem = if (obj != null && obj.optBoolean("ok", false)) {
                        parseRawPunchItem(obj.optJSONObject("punch_ack"))
                    } else {
                        null
                    }
                    if (ackItem != null &&
                        ackItem.punchId == punchId &&
                        ackItem.fromVeloxId.equals(cleanTargetId, ignoreCase = true)
                    ) {
                        val decryptedJson = try {
                            decryptWithSharedSecretFfi(
                                cleanSecret,
                                CTX_PUNCH_ACK,
                                ackAad,
                                ackItem.encryptedPayload,
                            )
                        } catch (_: FfiException) {
                            null
                        } catch (_: LinkageError) {
                            null
                        } catch (_: RuntimeException) {
                            null
                        }
                        val parsed = decryptedJson?.let(::parsePunchPayloadJson)
                        if (parsed != null && isPunchTimestampFresh(parsed.tsUnix)) {
                            val hostPubAddr = parsed.pubAddr?.trim()
                                ?.takeIf { it.isNotEmpty() && isSafePunchTargetAddr(it) }
                            val hostPubV6 = parsed.pubV6?.trim()
                                ?.takeIf { it.isNotEmpty() && isSafePunchTargetAddr(it) }
                            val socketIsV6 = myPubAddr.startsWith('[')
                            if (hostPubAddr != null && hostPubAddr.startsWith('[') == socketIsV6) {
                                try {
                                    punchSocket.sendPunchBurst(hostPubAddr)
                                } catch (_: FfiException) {
                                    // Still return hostPubAddr so QUIC handshake can attempt over the same socket.
                                } catch (_: RuntimeException) {
                                    // Best-effort punch burst.
                                }
                            }
                            val preferDirectV6 = hostPubV6 != null &&
                                (
                                    hostPubAddr == null ||
                                        (
                                            myPubV6 != null &&
                                                runCatching { punchSocket.natIsSymmetric() }.getOrDefault(false)
                                            )
                                    )
                            val selected = if (preferDirectV6) hostPubV6 else (hostPubAddr ?: hostPubV6)
                            if (selected != null) {
                                return@withContext selected
                            }
                        }
                    }
                }
            }

            val remaining = deadlineMs - SystemClock.elapsedRealtime()
            if (remaining <= 0L) break
            try {
                delay(minOf(PUNCH_POLL_INTERVAL_MS, remaining))
            } catch (e: CancellationException) {
                throw e
            }
        }
        null
    }

    /**
     * Attempts to decrypt an incoming host-side punch request against a prioritized list of
     * authorized candidate secrets (matching friend inbound secret or active temporary pairing PIN).
     * Returns `(matchedSecret, DecryptedPunchPayload)` on authenticated match, or `null`.
     */
    fun decryptIncomingPunch(
        fromVeloxId: String,
        hostVeloxId: String,
        punchId: String,
        encryptedPayload: String,
        candidateSecrets: List<String>,
    ): Pair<String, DecryptedPunchPayload>? {
        val cleanFromId = fromVeloxId.trim().uppercase(Locale.US)
        val cleanHostId = hostVeloxId.trim().uppercase(Locale.US)
        val cleanPunchId = punchId.trim()
        val cleanEnc = encryptedPayload.trim()
        if (cleanFromId.isEmpty() || cleanHostId.isEmpty() || cleanPunchId.isEmpty() || cleanEnc.isEmpty()) {
            return null
        }

        val aad = "$cleanFromId:$cleanHostId:$cleanPunchId"
        val tried = HashSet<String>()
        for (rawSecret in candidateSecrets) {
            val secret = rawSecret.trim()
            if (secret.isEmpty() || !tried.add(secret)) continue
            val decrypted = try {
                decryptWithSharedSecretFfi(secret, CTX_PUNCH, aad, cleanEnc)
            } catch (_: FfiException) {
                null
            } catch (_: LinkageError) {
                return null
            } catch (_: RuntimeException) {
                null
            } ?: continue
            val payload = parsePunchPayloadJson(decrypted) ?: continue
            if (!isPunchTimestampFresh(payload.tsUnix)) continue
            return secret to payload
        }
        return null
    }

    suspend fun sendPunchAck(
        baseUrl: String,
        hostVeloxId: String,
        ownerToken: String,
        clientVeloxId: String,
        punchId: String,
        sharedSecret: String,
        hostPubAddr: String?,
        lanIp: String? = null,
        tailscaleIp: String? = null,
        port: Int = DEFAULT_PORT,
    ): Boolean = withContext(Dispatchers.IO) {
        val cleanBase = VeloxPrefs.normalizeCloudSignalingUrl(baseUrl) ?: return@withContext false
        val cleanHostId = hostVeloxId.trim().uppercase(Locale.US)
        val cleanClientId = clientVeloxId.trim().uppercase(Locale.US)
        val cleanPunchId = punchId.trim()
        val cleanSecret = sharedSecret.trim()
        if (cleanHostId.isEmpty() ||
            cleanClientId.isEmpty() ||
            cleanPunchId.isEmpty() ||
            cleanSecret.isEmpty() ||
            ownerToken.isBlank()
        ) {
            return@withContext false
        }

        val nowUnix = System.currentTimeMillis() / 1_000L
        val cleanPort = port.coerceIn(1, 65_535)
        val pubV6 = discoverPublicIpv6BestEffort(cleanPort)
        val innerObj = JSONObject()
            .put("pub_addr", hostPubAddr?.trim()?.takeIf { it.isNotEmpty() } ?: JSONObject.NULL)
            .put("lan_ip", lanIp?.trim()?.takeIf { it.isNotEmpty() } ?: JSONObject.NULL)
            .put("tailscale_ip", tailscaleIp?.trim()?.takeIf { it.isNotEmpty() } ?: JSONObject.NULL)
            .put("port", cleanPort)
            .put("ts_unix", nowUnix)
            .put("pin", JSONObject.NULL)
        if (pubV6 != null) {
            innerObj.put("pub_v6", pubV6)
        }
        val innerJson = innerObj.toString()

        // Exact AAD byte-for-byte identical to Windows: "$hostVeloxId:$clientVeloxId:$punchId"
        val aad = "$cleanHostId:$cleanClientId:$cleanPunchId"
        val encryptedAck = try {
            encryptWithSharedSecretFfi(cleanSecret, CTX_PUNCH_ACK, aad, innerJson)
        } catch (_: FfiException) {
            return@withContext false
        } catch (_: LinkageError) {
            return@withContext false
        } catch (_: RuntimeException) {
            return@withContext false
        }

        val body = JSONObject()
            .put("punch_id", cleanPunchId)
            .put("from_velox_id", cleanHostId)
            .put("owner_token", ownerToken.trim())
            .put("target_velox_id", cleanClientId)
            .put("encrypted_payload", encryptedAck)

        val res = postJson("$cleanBase/api/v1/punch-ack", body) ?: return@withContext false
        if (res.statusCode !in 200..299) return@withContext false
        parseJsonObjectSafe(res.body)?.optBoolean("ok", false) == true
    }

    /**
     * Sends a zero-knowledge E2E-encrypted Remote Wake-on-LAN request (`POST /api/v1/wol-relay`)
     * through an online saved friend device acting as a LAN WoL bridge.
     *
     * Returns [Result.success] containing the chosen bridge friend's display name on HTTP 200 `{ok:true}`.
     */
    suspend fun sendWolRelayViaOnlineFriend(
        context: Context,
        targetMac: String,
        excludeVeloxId: String? = null,
    ): Result<String> = withContext(Dispatchers.IO) {
        val appCtx = context.applicationContext ?: context
        I18n.init(appCtx)

        if (!VeloxPrefs.isCloudSignalingEnabled(appCtx)) {
            return@withContext Result.failure(
                IllegalStateException(tr("Cloud Signaling disattivato nelle impostazioni.")),
            )
        }
        val cleanMac = targetMac.trim()
        if (cleanMac.isEmpty()) {
            return@withContext Result.failure(
                IllegalArgumentException(tr("Indirizzo MAC non valido.")),
            )
        }
        val baseUrl = VeloxPrefs.normalizeCloudSignalingUrl(VeloxPrefs.getCloudSignalingUrl(appCtx))
            ?: return@withContext Result.failure(
                IllegalStateException(tr("URL Cloud Signaling non valido.")),
            )

        val certSha = VeloxPrefs.getOrCreateDeviceIdentitySha256(appCtx)
            ?.trim()
            ?.lowercase(Locale.US)
            ?.takeIf { it.length == 64 }
            ?: return@withContext Result.failure(
                IllegalStateException(tr("Identità locale non pronta per il ponte WoL.")),
            )
        val myVeloxId = try {
            deriveVeloxId(certSha).trim().uppercase(Locale.US)
        } catch (_: LinkageError) {
            return@withContext Result.failure(
                IllegalStateException(tr("Core nativo non pronto.")),
            )
        } catch (_: RuntimeException) {
            return@withContext Result.failure(
                IllegalStateException(tr("Identità locale non pronta per il ponte WoL.")),
            )
        }
        if (myVeloxId.isEmpty()) {
            return@withContext Result.failure(
                IllegalStateException(tr("Identità locale non pronta per il ponte WoL.")),
            )
        }
        val ownerToken = VeloxPrefs.getOrCreateCloudOwnerToken(appCtx).trim()
        if (ownerToken.isEmpty()) {
            return@withContext Result.failure(
                IllegalStateException(tr("Identità locale non pronta per il ponte WoL.")),
            )
        }

        val excludeId = excludeVeloxId?.trim()?.uppercase(Locale.US)?.takeIf { it.isNotEmpty() }
        val seenIds = HashSet<String>()
        val candidates = VeloxPrefs.getSavedFriends(appCtx).filter { friend ->
            val id = friend.veloxId.trim().uppercase(Locale.US)
            id.startsWith("VLX-") &&
                id != myVeloxId &&
                id != excludeId &&
                friend.friendSecret.trim().isNotEmpty() &&
                seenIds.add(id)
        }
        if (candidates.isEmpty()) {
            return@withContext Result.failure(
                IllegalStateException(tr("Nessun dispositivo amico disponibile come ponte WoL.")),
            )
        }

        val candidateIds = candidates.map { it.veloxId.trim().uppercase(Locale.US) }
        var presence = fetchPresence(baseUrl, myVeloxId, ownerToken, candidateIds)
        if (presence.isEmpty()) {
            val inboxKeypair = try {
                VeloxPrefs.getOrCreateInboxKeypair(appCtx)
            } catch (_: FfiException) {
                null
            } catch (_: LinkageError) {
                null
            } catch (_: RuntimeException) {
                null
            }
            if (inboxKeypair != null) {
                val deviceName = VeloxPrefs.getDeviceName(appCtx)
                val userTag = VeloxPrefs.getOrCreateUserTag(appCtx, certSha, deviceName)
                register(
                    baseUrl = baseUrl,
                    veloxId = myVeloxId,
                    userTag = userTag,
                    displayName = deviceName,
                    certSha256 = certSha,
                    inboxPubkey = inboxKeypair.publicKeyB64,
                    ownerToken = ownerToken,
                    accepting = VeloxScreenHostService.isRunning.value,
                    os = "android",
                )
                presence = fetchPresence(baseUrl, myVeloxId, ownerToken, candidateIds)
            }
        }

        val selectedBridges = candidates
            .filter {
                val st = presence[it.veloxId.trim().uppercase(Locale.US)]
                st != null && (st.inboxOnline || st.online)
            }
            .sortedWith(
                compareBy(
                    { if (it.os.equals("windows", ignoreCase = true)) 0 else 1 },
                    { if (presence[it.veloxId.trim().uppercase(Locale.US)]?.online == true) 0 else 1 },
                ),
            )
        if (selectedBridges.isEmpty()) {
            return@withContext Result.failure(
                IllegalStateException(tr("Nessun dispositivo amico online per inoltrare l'accensione.")),
            )
        }

        var lastErrorMsg = tr("Impossibile contattare il server Cloud Velox.")
        for (bridge in selectedBridges) {
            val bridgeId = bridge.veloxId.trim().uppercase(Locale.US)
            val sharedSecret = bridge.friendSecret.trim()
            val wolId = generateRandomHexId(16)
            val tsUnix = (System.currentTimeMillis() / 1_000L).coerceAtLeast(1L)

            val encryptedPayload = try {
                encryptWolRelayPayloadFfi(
                    sharedSecret = sharedSecret,
                    fromId = myVeloxId,
                    bridgeId = bridgeId,
                    wolId = wolId,
                    targetMac = cleanMac,
                    tsUnix = tsUnix.toULong(),
                )
            } catch (_: FfiException) {
                return@withContext Result.failure(
                    IllegalArgumentException(tr("Indirizzo MAC non valido o cifratura WoL fallita.")),
                )
            } catch (_: LinkageError) {
                return@withContext Result.failure(
                    IllegalStateException(tr("Core nativo non pronto.")),
                )
            } catch (_: RuntimeException) {
                return@withContext Result.failure(
                    IllegalStateException(tr("Errore cifratura richiesta WoL.")),
                )
            }

            val body = JSONObject()
                .put("from_velox_id", myVeloxId)
                .put("owner_token", ownerToken)
                .put("wol_id", wolId)
                .put("bridge_velox_id", bridgeId)
                .put("encrypted_payload", encryptedPayload)

            val res = postJson("$baseUrl/api/v1/wol-relay", body)
            if (res == null) {
                return@withContext Result.failure(
                    IOException(tr("Impossibile contattare il server Cloud Velox.")),
                )
            }
            val obj = parseJsonObjectSafe(res.body)
            if (res.statusCode in 200..299 && obj?.optBoolean("ok", false) == true) {
                val bridgeLabel = VeloxPrefs.sanitizeDisplayText(bridge.name, 64) ?: bridgeId
                return@withContext Result.success(bridgeLabel)
            }
            val errCode = obj?.optNonNullString("error") ?: "http_${res.statusCode}"
            if (errCode == "bridge_not_found") {
                lastErrorMsg = tr("Nessun dispositivo amico online per inoltrare l'accensione.")
                continue
            }
            lastErrorMsg = when (errCode) {
                "rate_limited" -> tr("Troppi tentativi: attendi un minuto.")
                "peer_not_registered", "unauthorized" -> tr("Registrazione cloud in aggiornamento: riprova tra un istante.")
                else -> trf("Inoltro WoL non riuscito (%s).", errCode)
            }
            return@withContext Result.failure(IllegalStateException(lastErrorMsg))
        }

        Result.failure(IllegalStateException(lastErrorMsg))
    }

    /**
     * Builds deduplicated direct P2P endpoint candidates (`lanIp`, `tailscaleIp`, direct 0-hop
     * `pubV6`, `pubAddr`) with strict validation on `pubV6` and `pubAddr`.
     */
    fun buildDirectConnectCandidates(
        lanIp: String?,
        tailscaleIp: String?,
        pubV6: String?,
        pubAddr: String?,
        defaultPort: Int = DEFAULT_PORT,
    ): List<String> {
        val cleanPort = defaultPort.coerceIn(1, 65_535)
        val out = ArrayList<String>(4)
        val seen = HashSet<String>(4)

        fun addHostOrEndpoint(raw: String?, requireSafePunch: Boolean) {
            val trimmed = raw?.trim()?.takeIf { it.isNotEmpty() } ?: return
            val formatted = if (trimmed.startsWith('[')) {
                if (trimmed.contains("]:")) trimmed else "$trimmed:$cleanPort"
            } else if (trimmed.count { it == ':' } == 1) {
                trimmed
            } else if (trimmed.contains(':')) {
                "[$trimmed]:$cleanPort"
            } else {
                "$trimmed:$cleanPort"
            }
            if (requireSafePunch && !isSafePunchTargetAddr(formatted)) return
            if (seen.add(formatted.lowercase(Locale.US))) {
                out.add(formatted)
            }
        }

        addHostOrEndpoint(lanIp, requireSafePunch = false)
        addHostOrEndpoint(tailscaleIp, requireSafePunch = false)
        addHostOrEndpoint(pubV6, requireSafePunch = true)
        addHostOrEndpoint(pubAddr, requireSafePunch = true)
        return out
    }

    private fun discoverPublicIpv6BestEffort(listenPort: Int? = null): String? {
        val raw = runCatching { discoverPublicIpv6EndpointStunFfi(IPV6_STUN_TIMEOUT_MS) }
            .getOrNull()
            ?.trim()
            ?.takeIf { it.isNotBlank() }
            ?: return null
        val candidate = if (listenPort != null && listenPort in 1..65_535 && raw.startsWith('[')) {
            val closeIdx = raw.indexOf(']')
            if (closeIdx > 1) {
                "${raw.substring(0, closeIdx + 1)}:$listenPort"
            } else {
                raw
            }
        } else {
            raw
        }
        return candidate.takeIf { isSafePunchTargetAddr(it) }
    }

    /**
     * Posts a safe Android system notification for an incoming Cloud Friend Request.
     * Checks `POST_NOTIFICATIONS` on Android 13+ (API 33+) and catches `SecurityException`.
     */
    fun notifyIncomingFriendRequest(
        context: Context,
        fromName: String,
        fromTag: String,
        securityCode: String,
    ) {
        val appCtx = context.applicationContext ?: context
        I18n.init(appCtx)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(appCtx, Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            return
        }
        val manager = appCtx.getSystemService(NotificationManager::class.java) ?: return
        val channel = NotificationChannel(
            FRIEND_REQUEST_CHANNEL_ID,
            tr("Richieste di amicizia Velox"),
            NotificationManager.IMPORTANCE_HIGH,
        ).apply {
            description = tr("Notifiche per richieste di amicizia Velox in arrivo.")
        }
        try {
            manager.createNotificationChannel(channel)
        } catch (_: RuntimeException) {
            return
        }

        val safeTag = VeloxPrefs.sanitizeDisplayText(fromTag, 32) ?: "Velox"
        val safeName = VeloxPrefs.sanitizeDisplayText(fromName, 64) ?: safeTag
        val safeCode = VeloxPrefs.sanitizeDisplayText(securityCode, 24).orEmpty()

        val openAppIntent = Intent(appCtx, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val openPending = PendingIntent.getActivity(
            appCtx,
            REQUEST_CODE_OPEN_CLOUD_FRIEND,
            openAppIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val contentText = if (safeCode.isNotEmpty()) {
            trf("%s · Codice %s — Apri Velox per rispondere", safeName, safeCode)
        } else {
            trf("%s — Apri Velox per accettare o rifiutare", safeName)
        }

        val notification = NotificationCompat.Builder(appCtx, FRIEND_REQUEST_CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_stat_velox)
            .setContentTitle(trf("Richiesta di amicizia: %s", safeTag))
            .setContentText(contentText)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setCategory(NotificationCompat.CATEGORY_SOCIAL)
            .setAutoCancel(true)
            .setContentIntent(openPending)
            .build()

        val notifId = CLOUD_FRIEND_NOTIF_BASE_ID + (safeTag.lowercase(Locale.US).hashCode() and 0xFF)
        try {
            manager.notify(notifId, notification)
        } catch (_: SecurityException) {
            // Permission revoked concurrently; fail safely without crashing.
        }
    }

    fun isPunchTimestampFresh(tsUnix: Long): Boolean {
        if (tsUnix <= 0L) return false
        val nowSec = System.currentTimeMillis() / 1_000L
        return abs(nowSec - tsUnix) <= PUNCH_FRESHNESS_WINDOW_SEC
    }

    /**
     * Strictly validates a UDP punch target address without ever triggering DNS resolution:
     * - Only literal IPv4 `a.b.c.d:port` or bracketed IPv6 `[...]:port` with `port in 1..65535`.
     * - Rejects loopback (`127.0.0.0/8`, `::1`), unspecified (`0.0.0.0/8`, `::`), multicast
     *   (`224.0.0.0/4`, `ff00::/8`), broadcast (`255.255.255.255`), and IPv4-mapped/compatible
     *   IPv6 encodings of any of those classes.
     */
    fun isSafePunchTargetAddr(raw: String): Boolean {
        if (raw.isEmpty() || raw.length > 64) return false
        if (raw.any { it.isISOControl() }) return false
        val trimmed = raw.trim()
        if (trimmed.isEmpty() || trimmed.any { it.isWhitespace() }) return false

        if (trimmed.startsWith('[')) {
            val closeIdx = trimmed.indexOf(']')
            if (closeIdx <= 1 || closeIdx + 2 >= trimmed.length || trimmed[closeIdx + 1] != ':') {
                return false
            }
            val host = trimmed.substring(1, closeIdx)
            val portStr = trimmed.substring(closeIdx + 2)
            if (parseStrictPort(portStr) == null) return false
            val ipv6Bytes = parseStrictIpv6Bytes(host) ?: return false
            return isSafeIpv6Bytes(ipv6Bytes)
        }

        if ('[' in trimmed || ']' in trimmed) return false
        val colonIdx = trimmed.indexOf(':')
        if (colonIdx <= 0 || colonIdx != trimmed.lastIndexOf(':')) return false
        val host = trimmed.substring(0, colonIdx)
        val portStr = trimmed.substring(colonIdx + 1)
        if (parseStrictPort(portStr) == null) return false
        val ipv4Bytes = parseStrictIpv4Bytes(host) ?: return false
        return isSafeIpv4Bytes(ipv4Bytes[0], ipv4Bytes[1], ipv4Bytes[2], ipv4Bytes[3])
    }

    private fun parseStrictPort(raw: String): Int? {
        if (raw.isEmpty() || raw.length > 5) return null
        if (raw[0] == '0') return null
        if (!raw.all { it in '0'..'9' }) return null
        val port = raw.toIntOrNull() ?: return null
        return port.takeIf { it in 1..65_535 }
    }

    private fun parseStrictIpv4Bytes(host: String): IntArray? {
        if (host.length < 7 || host.length > 15) return null
        val parts = host.split('.')
        if (parts.size != 4) return null
        val out = IntArray(4)
        for (i in 0 until 4) {
            val p = parts[i]
            if (p.isEmpty() || p.length > 3) return null
            if (p.length > 1 && p[0] == '0') return null
            if (!p.all { it in '0'..'9' }) return null
            val v = p.toIntOrNull() ?: return null
            if (v !in 0..255) return null
            out[i] = v
        }
        return out
    }

    private fun isSafeIpv4Bytes(b0: Int, b1: Int, b2: Int, b3: Int): Boolean {
        if (b0 == 0) return false // Unspecified 0.0.0.0/8
        if (b0 == 127) return false // Loopback 127.0.0.0/8
        if (b0 in 224..239) return false // Multicast 224.0.0.0/4
        if (b0 == 255 && b1 == 255 && b2 == 255 && b3 == 255) return false // Broadcast
        return true
    }

    private fun parseStrictIpv6Bytes(host: String): ByteArray? {
        if (host.isEmpty() || host.length > 45 || !host.contains(':')) return null
        if (host.any { it !in '0'..'9' && it !in 'a'..'f' && it !in 'A'..'F' && it != ':' && it != '.' }) {
            return null
        }
        val doubleColonIdx = host.indexOf("::")
        if (doubleColonIdx >= 0 && host.indexOf("::", doubleColonIdx + 2) >= 0) {
            return null
        }
        if (host.contains(":::")) return null

        var effective = host
        var trailingV4: IntArray? = null
        if (host.contains('.')) {
            val lastColon = host.lastIndexOf(':')
            if (lastColon < 0) return null
            trailingV4 = parseStrictIpv4Bytes(host.substring(lastColon + 1)) ?: return null
            effective = if (doubleColonIdx >= 0 && lastColon == doubleColonIdx + 1) {
                host.substring(0, doubleColonIdx + 2)
            } else {
                host.substring(0, lastColon)
            }
        }

        val targetGroups = if (trailingV4 != null) 6 else 8

        fun parseHexGroups(segment: String): IntArray? {
            if (segment.isEmpty()) return IntArray(0)
            if (segment.startsWith(':') || segment.endsWith(':')) return null
            val parts = segment.split(':')
            val res = IntArray(parts.size)
            for (i in parts.indices) {
                val p = parts[i]
                if (p.isEmpty() || p.length > 4) return null
                var value = 0
                for (ch in p) {
                    val digit = when (ch) {
                        in '0'..'9' -> ch - '0'
                        in 'a'..'f' -> ch - 'a' + 10
                        in 'A'..'F' -> ch - 'A' + 10
                        else -> return null
                    }
                    value = (value shl 4) or digit
                }
                res[i] = value
            }
            return res
        }

        val groups = IntArray(8)
        val dcIdx = effective.indexOf("::")
        if (dcIdx >= 0) {
            val left = parseHexGroups(effective.substring(0, dcIdx)) ?: return null
            val right = parseHexGroups(effective.substring(dcIdx + 2)) ?: return null
            val zeros = targetGroups - left.size - right.size
            if (zeros < 1) return null
            for (i in left.indices) groups[i] = left[i]
            val rightStart = left.size + zeros
            for (i in right.indices) groups[rightStart + i] = right[i]
        } else {
            val all = parseHexGroups(effective) ?: return null
            if (all.size != targetGroups) return null
            for (i in all.indices) groups[i] = all[i]
        }

        if (trailingV4 != null) {
            groups[6] = (trailingV4[0] shl 8) or trailingV4[1]
            groups[7] = (trailingV4[2] shl 8) or trailingV4[3]
        }

        val bytes = ByteArray(16)
        for (i in 0 until 8) {
            bytes[i * 2] = ((groups[i] ushr 8) and 0xFF).toByte()
            bytes[i * 2 + 1] = (groups[i] and 0xFF).toByte()
        }
        return bytes
    }

    private fun isSafeIpv6Bytes(b: ByteArray): Boolean {
        if (b.size != 16) return false
        val allZeroFirst10 = (0 until 10).all { b[it] == 0.toByte() }
        val allZeroFirst12 = allZeroFirst10 && b[10] == 0.toByte() && b[11] == 0.toByte()
        val allZeroFirst15 = allZeroFirst12 && b[12] == 0.toByte() && b[13] == 0.toByte() && b[14] == 0.toByte()
        // Unspecified (::) and Loopback (::1)
        if (allZeroFirst15 && (b[15] == 0.toByte() || b[15] == 1.toByte())) return false
        // Multicast (ff00::/8)
        if ((b[0].toInt() and 0xFF) == 0xFF) return false
        // IPv4-mapped (::ffff:0:0/96)
        if (allZeroFirst10 &&
            (b[10].toInt() and 0xFF) == 0xFF &&
            (b[11].toInt() and 0xFF) == 0xFF
        ) {
            return isSafeIpv4Bytes(
                b[12].toInt() and 0xFF,
                b[13].toInt() and 0xFF,
                b[14].toInt() and 0xFF,
                b[15].toInt() and 0xFF,
            )
        }
        // Deprecated IPv4-compatible (::/96)
        if (allZeroFirst12) {
            return isSafeIpv4Bytes(
                b[12].toInt() and 0xFF,
                b[13].toInt() and 0xFF,
                b[14].toInt() and 0xFF,
                b[15].toInt() and 0xFF,
            )
        }
        return true
    }

    private fun parsePunchPayloadJson(raw: String): DecryptedPunchPayload? {
        val obj = parseJsonObjectSafe(raw) ?: return null
        val port = obj.optInt("port", DEFAULT_PORT).takeIf { it in 1..65_535 } ?: DEFAULT_PORT
        val safePubV6 = obj.optNonNullString("pub_v6")?.takeIf { isSafePunchTargetAddr(it) }
        return DecryptedPunchPayload(
            pubAddr = obj.optNonNullString("pub_addr"),
            lanIp = obj.optNonNullString("lan_ip"),
            tailscaleIp = obj.optNonNullString("tailscale_ip"),
            port = port,
            tsUnix = obj.optLong("ts_unix", 0L).coerceAtLeast(0L),
            pin = obj.optNonNullString("pin"),
            pubV6 = safePubV6,
        )
    }

    private fun parseRawWolItem(obj: JSONObject?): CloudRawWolItem? {
        if (obj == null) return null
        val wolId = obj.optNonNullString("wol_id") ?: return null
        val fromId = obj.optNonNullString("from_velox_id")?.uppercase(Locale.US) ?: return null
        val enc = obj.optNonNullString("encrypted_payload") ?: return null
        val createdAt = obj.optLong("created_at", 0L).coerceAtLeast(0L)
        return CloudRawWolItem(
            wolId = wolId,
            fromVeloxId = fromId,
            encryptedPayload = enc,
            createdAt = createdAt,
        )
    }

    private fun parseRawWolList(arr: JSONArray?): List<CloudRawWolItem> {
        if (arr == null || arr.length() == 0) return emptyList()
        val out = ArrayList<CloudRawWolItem>(minOf(arr.length(), MAX_WOL_RELAY_ITEMS))
        for (i in 0 until minOf(arr.length(), MAX_WOL_RELAY_ITEMS)) {
            val item = parseRawWolItem(arr.optJSONObject(i)) ?: continue
            out.add(item)
        }
        return out
    }

    private fun parseRawPunchItem(obj: JSONObject?): CloudRawPunchItem? {
        if (obj == null) return null
        val punchId = obj.optNonNullString("punch_id") ?: return null
        val fromId = obj.optNonNullString("from_velox_id")?.uppercase(Locale.US) ?: return null
        val enc = obj.optNonNullString("encrypted_payload") ?: return null
        val createdAt = obj.optLong("created_at", 0L).coerceAtLeast(0L)
        return CloudRawPunchItem(
            punchId = punchId,
            fromVeloxId = fromId,
            encryptedPayload = enc,
            createdAt = createdAt,
        )
    }

    private fun parseRawPunchList(arr: JSONArray?): List<CloudRawPunchItem> {
        if (arr == null || arr.length() == 0) return emptyList()
        val out = ArrayList<CloudRawPunchItem>(minOf(arr.length(), 16))
        for (i in 0 until minOf(arr.length(), 16)) {
            val item = parseRawPunchItem(arr.optJSONObject(i)) ?: continue
            out.add(item)
        }
        return out
    }

    private fun parsePeerSummary(obj: JSONObject?): CloudPeerSummary? {
        if (obj == null) return null
        val veloxId = obj.optNonNullString("velox_id")?.uppercase(Locale.US) ?: return null
        val userTag = VeloxPrefs.sanitizeUserTag(obj.optNonNullString("user_tag")) ?: return null
        val certSha = obj.optNonNullString("cert_sha256")?.lowercase(Locale.US)
            ?.takeIf { it.length == 64 } ?: return null
        val inboxPub = VeloxPrefs.sanitizeInboxKeyB64(obj.optNonNullString("inbox_pubkey")) ?: return null
        val displayName = VeloxPrefs.sanitizeDisplayText(obj.optNonNullString("display_name"), 48)
            ?: userTag.substringBefore('#')
        val os = VeloxPrefs.sanitizeDisplayText(obj.optNonNullString("os"), 24)
            ?.lowercase(Locale.US) ?: "windows"
        val online = obj.optBoolean("online", false)
        val inboxOnline = obj.optBoolean("inbox_online", online)
        return CloudPeerSummary(
            veloxId = veloxId,
            userTag = userTag,
            displayName = displayName,
            os = os,
            online = online,
            certSha256 = certSha,
            inboxPubkey = inboxPub,
            inboxOnline = inboxOnline,
        )
    }

    private fun getJson(
        fullUrl: String,
        headers: Map<String, String> = emptyMap(),
    ): HttpResult? {
        val conn = openStrictHttpsConnection(fullUrl, "GET", headers) ?: return null
        return try {
            val code = conn.responseCode
            val stream = if (code in 200..299) conn.inputStream else conn.errorStream
            val body = readBoundedUtf8(stream)
            HttpResult(code, body)
        } catch (_: IOException) {
            null
        } catch (_: SecurityException) {
            null
        } catch (_: RuntimeException) {
            null
        } finally {
            conn.disconnect()
        }
    }

    private fun postJson(
        fullUrl: String,
        jsonBody: JSONObject,
        headers: Map<String, String> = emptyMap(),
    ): HttpResult? {
        val conn = openStrictHttpsConnection(fullUrl, "POST", headers) ?: return null
        return try {
            val bytes = jsonBody.toString().toByteArray(Charsets.UTF_8)
            conn.doOutput = true
            conn.setRequestProperty("Content-Type", "application/json; charset=utf-8")
            conn.setFixedLengthStreamingMode(bytes.size)
            conn.outputStream.use { out ->
                out.write(bytes)
                out.flush()
            }
            val code = conn.responseCode
            val stream = if (code in 200..299) conn.inputStream else conn.errorStream
            val body = readBoundedUtf8(stream)
            HttpResult(code, body)
        } catch (_: IOException) {
            null
        } catch (_: SecurityException) {
            null
        } catch (_: RuntimeException) {
            null
        } finally {
            conn.disconnect()
        }
    }

    private fun openStrictHttpsConnection(
        fullUrl: String,
        method: String,
        headers: Map<String, String>,
    ): HttpsURLConnection? {
        val parsed = try {
            URL(fullUrl)
        } catch (_: MalformedURLException) {
            return null
        }
        if (!parsed.protocol.equals("https", ignoreCase = true)) {
            return null
        }
        if (parsed.host.isNullOrBlank() || parsed.userInfo != null) {
            return null
        }
        val rawConn = try {
            parsed.openConnection()
        } catch (_: IOException) {
            return null
        } catch (_: SecurityException) {
            return null
        }
        val https = rawConn as? HttpsURLConnection ?: return null
        https.requestMethod = method
        https.connectTimeout = CONNECT_TIMEOUT_MS
        https.readTimeout = READ_TIMEOUT_MS
        https.instanceFollowRedirects = false
        https.useCaches = false
        https.setRequestProperty("Accept", "application/json")
        https.setRequestProperty("User-Agent", "Velox-Android/0.26.0")
        for ((k, v) in headers) {
            https.setRequestProperty(k, v)
        }
        return https
    }

    private fun readBoundedUtf8(stream: InputStream?): String {
        if (stream == null) return ""
        return try {
            stream.use { input ->
                val buffer = ByteArray(4_096)
                val out = ByteArrayOutputStream()
                var total = 0
                while (total < MAX_RESPONSE_BYTES) {
                    val toRead = minOf(buffer.size, MAX_RESPONSE_BYTES - total)
                    val n = input.read(buffer, 0, toRead)
                    if (n <= 0) break
                    out.write(buffer, 0, n)
                    total += n
                }
                out.toString(Charsets.UTF_8.name())
            }
        } catch (_: IOException) {
            ""
        }
    }

    private fun parseJsonObjectSafe(raw: String): JSONObject? {
        val trimmed = raw.trim()
        if (trimmed.isEmpty() || !trimmed.startsWith('{')) return null
        return try {
            JSONObject(trimmed)
        } catch (_: JSONException) {
            null
        }
    }

    private fun generateRandomHexId(numBytes: Int): String {
        val bytes = ByteArray(numBytes)
        secureRandom.nextBytes(bytes)
        return buildString(numBytes * 2) {
            for (b in bytes) {
                val v = b.toInt() and 0xFF
                append(LOWER_HEX[v ushr 4])
                append(LOWER_HEX[v and 0x0F])
            }
        }
    }

    private fun JSONObject.optNonNullString(key: String): String? {
        if (!has(key) || isNull(key)) return null
        return optString(key, "").trim().takeIf { it.isNotEmpty() }
    }
}
