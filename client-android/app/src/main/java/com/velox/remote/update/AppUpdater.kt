package com.velox.remote.update

import android.app.Activity
import android.app.PendingIntent
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInfo
import android.content.pm.PackageInstaller
import android.content.pm.PackageManager
import android.content.pm.Signature
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import androidx.core.content.FileProvider
import androidx.core.content.pm.PackageInfoCompat
import com.velox.remote.bridge.VeloxPrefs
import com.velox.remote.i18n.I18n
import com.velox.remote.i18n.tr
import com.velox.remote.i18n.trf
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.isActive
import kotlinx.coroutines.job
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONException
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import java.util.Locale
import java.util.concurrent.atomic.AtomicBoolean

data class AvailableAppUpdate(
    val versionName: String,
    val versionCode: Long?,
    val downloadUrl: String,
    val sha256: String?,
    val sizeBytes: Long?,
    val sourceLabel: String,
    val useGitHubAuth: Boolean,
)

sealed interface UpdateCheckResult {
    data class Available(val update: AvailableAppUpdate) : UpdateCheckResult
    data object UpToDate : UpdateCheckResult
    data class Error(val message: String) : UpdateCheckResult
}

sealed interface InstallResult {
    data object Launched : InstallResult
    data object NeedsInstallPermission : InstallResult
    data class Error(val message: String) : InstallResult
}

data class Semver(
    val major: Int,
    val minor: Int,
    val patch: Int,
    val isPrerelease: Boolean = false,
) : Comparable<Semver> {
    override fun compareTo(other: Semver): Int {
        if (major != other.major) return major.compareTo(other.major)
        if (minor != other.minor) return minor.compareTo(other.minor)
        if (patch != other.patch) return patch.compareTo(other.patch)
        if (isPrerelease != other.isPrerelease) return if (isPrerelease) -1 else 1
        return 0
    }
}

/**
 * Triple-source 1-tap in-app updater for Velox Android:
 * - Source 1: Local Tailscale/LAN Windows Velox PC (`http://<private-ip>:47987/velox-update/manifest.json`),
 *   strictly restricted to RFC1918 and Tailscale CGNAT (`100.64.0.0/10`) IPv4 literals.
 * - Source 2: Global zero-token Velox Cloud release proxy
 *   (`https://velox-signaling.vercel.app/api/v1/latest-release`), rate-limit-free with mandatory
 *   GitHub Releases URL prefix + 64-hex SHA-256 verification.
 * - Source 3: GitHub Releases API (`https://api.github.com/repos/cosminministeri/velox/releases/latest`),
 *   supporting anonymous public releases and optional personal token with redirect header stripping.
 */
object AppUpdater {
    private const val PC_UPDATE_PORT = 47987
    private const val PC_UPDATE_PATH_PREFIX = "/velox-update/"
    private const val PC_MANIFEST_PATH = "/velox-update/manifest.json"
    private const val PC_CONNECT_TIMEOUT_MS = 2_500
    private const val PC_READ_TIMEOUT_MS = 3_000
    private const val MAX_PEER_PROBES = 8

    private const val CLOUD_LATEST_RELEASE_URL =
        "https://velox-signaling.vercel.app/api/v1/latest-release"
    private const val ALLOWED_CLOUD_APK_URL_PREFIX =
        "https://github.com/cosminministeri/velox/releases/download/"
    private const val CLOUD_CONNECT_TIMEOUT_MS = 3_500
    private const val CLOUD_READ_TIMEOUT_MS = 3_500
    private const val MAX_CLOUD_JSON_BYTES = 128 * 1024
    private const val SOURCE_VELOX_CLOUD = "Velox Cloud"

    private const val GITHUB_LATEST_RELEASE_URL =
        "https://api.github.com/repos/cosminministeri/velox/releases/latest"
    private const val GITHUB_API_HOST = "api.github.com"
    private const val GITHUB_CONNECT_TIMEOUT_MS = 3_500
    private const val GITHUB_READ_TIMEOUT_MS = 3_500
    private const val PREFERRED_APK_NAME = "Velox-Android.apk"

    private const val DOWNLOAD_CONNECT_TIMEOUT_MS = 10_000
    private const val DOWNLOAD_READ_TIMEOUT_MS = 20_000
    private const val MAX_REDIRECTS = 4
    private const val MAX_PC_MANIFEST_BYTES = 128 * 1024
    private const val MAX_GITHUB_JSON_BYTES = 512 * 1024
    private const val MAX_APK_BYTES = 80L * 1024L * 1024L
    private const val DOWNLOAD_BUFFER_BYTES = 32 * 1024
    private const val PROGRESS_INTERVAL_NS = 120_000_000L
    private const val USER_AGENT = "Velox-Android"
    private const val UPDATES_SUBDIR = "updates"
    private const val APK_PART_NAME = "velox-update.apk.part"
    private const val APK_FINAL_NAME = "velox-update.apk"

    private val pendingInstallLock = Any()
    private val installCommitInProgress = AtomicBoolean(false)
    private val installScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val mainHandler = Handler(Looper.getMainLooper())

    @Volatile
    private var pendingInstallApkPath: String? = null

    @Volatile
    private var pendingInstallExpectedVersion: String? = null

    @Volatile
    private var pendingInstallExpectedSha256: String? = null

    fun hasPendingInstall(): Boolean = pendingInstallApkPath != null

    fun getPendingInstallApkPath(): String? = pendingInstallApkPath

    fun clearPendingInstall() {
        synchronized(pendingInstallLock) {
            pendingInstallApkPath = null
            pendingInstallExpectedVersion = null
            pendingInstallExpectedSha256 = null
        }
    }

    /**
     * Automatically resumes a pending APK installation once the user returns from
     * Android's "Unknown app sources" settings screen (`ON_RESUME`) with permission granted.
     */
    fun resumePendingInstallIfPermitted(context: Context): InstallResult? {
        if (installCommitInProgress.get()) return null
        val appContext = context.applicationContext ?: context
        I18n.init(appContext)
        val pending = synchronized(pendingInstallLock) {
            val path = pendingInstallApkPath ?: return null
            val file = File(path)
            if (!file.isFile || file.length() < 4L) {
                pendingInstallApkPath = null
                pendingInstallExpectedVersion = null
                pendingInstallExpectedSha256 = null
                return null
            }
            if (!appContext.packageManager.canRequestPackageInstalls()) {
                return null
            }
            val expVer = pendingInstallExpectedVersion
            val expSha = pendingInstallExpectedSha256
            pendingInstallApkPath = null
            pendingInstallExpectedVersion = null
            pendingInstallExpectedSha256 = null
            Triple(path, expVer, expSha)
        }
        val result = launchApkInstall(
            context = context,
            apkFile = File(pending.first),
            expectedVersionName = pending.second,
            expectedSha256 = pending.third,
        )
        if (result is InstallResult.Error) {
            UpdateInstallBus.publish(UpdateInstallEvent.Failed(result.message))
        }
        return result
    }

    internal fun cleanupUpdateCache(context: Context) {
        val appContext = context.applicationContext ?: context
        val updatesDir = File(appContext.cacheDir, UPDATES_SUBDIR)
        try {
            File(updatesDir, APK_FINAL_NAME).delete()
            File(updatesDir, APK_PART_NAME).delete()
        } catch (_: SecurityException) {
            // Best-effort cache cleanup.
        }
    }

    private sealed interface JsonFetchResult {
        data class Ok(val body: String) : JsonFetchResult
        data class HttpError(val code: Int) : JsonFetchResult
        data object NetworkError : JsonFetchResult
    }

    private sealed interface SourceProbeResult {
        data class Ok(val candidate: AvailableAppUpdate?) : SourceProbeResult
        data class Failed(val httpCode: Int? = null) : SourceProbeResult
    }

    fun getInstalledVersion(context: Context): Pair<String, Long> {
        val appContext = context.applicationContext ?: context
        val pm = appContext.packageManager
        val pkgName = appContext.packageName
        return try {
            val info = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                pm.getPackageInfo(pkgName, PackageManager.PackageInfoFlags.of(0L))
            } else {
                @Suppress("DEPRECATION")
                pm.getPackageInfo(pkgName, 0)
            }
            val verName = info.versionName?.trim().takeUnless { it.isNullOrEmpty() } ?: "0.0.0"
            val verCode = PackageInfoCompat.getLongVersionCode(info)
            verName to verCode
        } catch (_: PackageManager.NameNotFoundException) {
            "0.0.0" to 0L
        } catch (_: RuntimeException) {
            "0.0.0" to 0L
        }
    }

    fun parseSemver(raw: String): Semver? {
        val cleaned = raw.trim()
            .removePrefix("v")
            .removePrefix("V")
            .trim()
        if (cleaned.isEmpty()) return null

        val withoutBuild = cleaned.substringBefore('+')
        val dashIdx = withoutBuild.indexOf('-')
        val core = if (dashIdx >= 0) withoutBuild.substring(0, dashIdx) else withoutBuild
        val isPrerelease = dashIdx >= 0 && dashIdx < withoutBuild.length - 1

        val parts = core.split('.')
        if (parts.size !in 2..3) return null
        val major = parseNonNegativeInt(parts[0]) ?: return null
        val minor = parseNonNegativeInt(parts[1]) ?: return null
        val patch = if (parts.size == 3) parseNonNegativeInt(parts[2]) ?: return null else 0
        return Semver(major = major, minor = minor, patch = patch, isPrerelease = isPrerelease)
    }

    fun isNewerUpdate(
        currentVer: String,
        currentCode: Long,
        candVer: String,
        candCode: Long?,
    ): Boolean {
        val cur = parseSemver(currentVer)
        val cand = parseSemver(candVer)
        if (cur != null && cand != null) {
            val cmp = cand.compareTo(cur)
            if (cmp > 0) return true
            if (cmp < 0) return false
            return candCode != null && candCode > currentCode
        }
        return candCode != null && currentCode > 0L && candCode > currentCode
    }

    fun isMajorUpdate(currentVer: String, candVer: String): Boolean {
        val cur = parseSemver(currentVer) ?: return false
        val cand = parseSemver(candVer) ?: return false
        return cand.major > cur.major
    }

    suspend fun checkForUpdate(
        context: Context,
        peerIps: List<String>,
        githubToken: String?,
    ): UpdateCheckResult = withContext(Dispatchers.IO) {
        val (currentVer, currentCode) = getInstalledVersion(context)
        val normalizedToken = VeloxPrefs.normalizeGitHubToken(githubToken)

        val validPeers = LinkedHashSet<String>()
        for (rawIp in peerIps) {
            if (validPeers.size >= MAX_PEER_PROBES) break
            val ip = normalizeAllowedPrivateIpv4(rawIp) ?: continue
            validPeers.add(ip)
        }

        val (peerResults, cloudResult, githubResult) = coroutineScope {
            val peerDeferreds = validPeers.map { ip ->
                async { probePcUpdateServer(ip) }
            }
            val cloudDeferred = async { fetchCloudLatestRelease(currentVer, currentCode) }
            val githubDeferred = async { fetchGitHubLatestRelease(normalizedToken) }
            Triple(peerDeferreds.awaitAll(), cloudDeferred.await(), githubDeferred.await())
        }

        currentCoroutineContext().ensureActive()

        val anyPeerSucceeded = peerResults.any { it is SourceProbeResult.Ok }
        val cloudSucceeded = cloudResult is SourceProbeResult.Ok
        val githubSucceeded = githubResult is SourceProbeResult.Ok
        val anySourceSucceeded = anyPeerSucceeded || cloudSucceeded || githubSucceeded

        val peerCandidates = peerResults.mapNotNull { (it as? SourceProbeResult.Ok)?.candidate }
        val bestPeer = pickBestNewerCandidate(
            candidates = peerCandidates,
            currentVer = currentVer,
            currentCode = currentCode,
        )

        val validCloud = (cloudResult as? SourceProbeResult.Ok)?.candidate?.takeIf {
            isNewerUpdate(currentVer, currentCode, it.versionName, it.versionCode)
        }

        val validGithub = (githubResult as? SourceProbeResult.Ok)?.candidate?.takeIf {
            isNewerUpdate(currentVer, currentCode, it.versionName, it.versionCode)
        }

        var best: AvailableAppUpdate? = bestPeer
        if (validCloud != null && (best == null || isStrictlyNewerCandidate(validCloud, best))) {
            best = validCloud
        }
        if (validGithub != null && (best == null || isStrictlyNewerCandidate(validGithub, best))) {
            best = validGithub
        }

        if (best != null) {
            return@withContext UpdateCheckResult.Available(best)
        }
        if (anySourceSucceeded) {
            return@withContext UpdateCheckResult.UpToDate
        }

        val ghCode = (githubResult as? SourceProbeResult.Failed)?.httpCode
        val errorMessage = when {
            ghCode == 401 -> tr("Token GitHub non valido o scaduto.")
            ghCode == 403 -> if (normalizedToken != null) {
                tr("Accesso GitHub negato (HTTP 403): verifica permessi del token.")
            } else {
                tr("Accesso GitHub negato (HTTP 403): riprova più tardi o imposta un token.")
            }
            ghCode == 429 -> tr("Limite richieste GitHub raggiunto (HTTP 429): riprova più tardi.")
            ghCode == 404 -> if (normalizedToken == null) {
                tr("Nessun PC Velox raggiungibile su LAN/Tailscale (apri Velox sul PC o imposta un GitHub Token).")
            } else {
                tr("Nessun PC Velox raggiungibile e nessuna release trovata su GitHub.")
            }
            ghCode != null -> trf("Controllo fallito: nessun PC raggiungibile (GitHub HTTP %d).", ghCode)
            else -> tr("Controllo fallito: rete non raggiungibile.")
        }
        UpdateCheckResult.Error(errorMessage)
    }

    suspend fun downloadUpdate(
        context: Context,
        update: AvailableAppUpdate,
        githubToken: String?,
        onProgress: (Int) -> Unit,
    ): File = withContext(Dispatchers.IO) {
        val normalizedToken = VeloxPrefs.normalizeGitHubToken(githubToken)
        val expectedSha256 = update.sha256?.let(::normalizeSha256Hex)
        if (update.sha256 != null && expectedSha256 == null) {
            throw IOException(tr("Checksum SHA-256 non valido nel manifest."))
        }

        val initialUrl = validateDownloadUrl(
            rawUrl = update.downloadUrl,
            allowPrivateHttp = !update.useGitHubAuth,
        )
        if (initialUrl.protocol.equals("http", ignoreCase = true) && expectedSha256 == null) {
            throw IOException(tr("Checksum SHA-256 obbligatorio per aggiornamenti HTTP locali."))
        }
        if (update.sourceLabel == SOURCE_VELOX_CLOUD &&
            (!update.downloadUrl.startsWith(ALLOWED_CLOUD_APK_URL_PREFIX) || expectedSha256 == null)
        ) {
            throw IOException(tr("Manifest Cloud non valido: URL o SHA-256 mancanti."))
        }
        val allowRedirects = initialUrl.protocol.equals("https", ignoreCase = true)

        var currentUrl = initialUrl
        var sendAuth = update.useGitHubAuth &&
            normalizedToken != null &&
            currentUrl.protocol.equals("https", ignoreCase = true) &&
            currentUrl.host.equals(GITHUB_API_HOST, ignoreCase = true)
        var redirects = 0

        while (redirects <= MAX_REDIRECTS) {
            currentCoroutineContext().ensureActive()
            var conn: HttpURLConnection? = null
            var cancelHandle: kotlinx.coroutines.DisposableHandle? = null
            var redirectLocation: String? = null

            try {
                val http = (currentUrl.openConnection() as? HttpURLConnection)
                    ?: throw IOException(tr("Impossibile aprire la connessione di download."))
                conn = http
                cancelHandle = currentCoroutineContext().job.invokeOnCompletion { cause ->
                    if (cause != null) {
                        try {
                            http.disconnect()
                        } catch (_: RuntimeException) {
                            // Best-effort abort on coroutine cancellation.
                        }
                    }
                }
                http.requestMethod = "GET"
                http.connectTimeout = DOWNLOAD_CONNECT_TIMEOUT_MS
                http.readTimeout = DOWNLOAD_READ_TIMEOUT_MS
                http.useCaches = false
                http.instanceFollowRedirects = false
                http.setRequestProperty("User-Agent", USER_AGENT)
                http.setRequestProperty("Accept-Encoding", "identity")
                if (sendAuth) {
                    http.setRequestProperty("Authorization", "Bearer $normalizedToken")
                    http.setRequestProperty("Accept", "application/octet-stream")
                }

                val status = http.responseCode
                if (status in REDIRECT_STATUS_CODES) {
                    if (!allowRedirects) {
                        throw IOException(tr("Redirect non consentito dal server locale."))
                    }
                    if (redirects >= MAX_REDIRECTS) {
                        throw IOException(tr("Troppi redirect durante il download."))
                    }
                    val location = http.getHeaderField("Location")?.trim().orEmpty()
                    if (!location.startsWith("https://", ignoreCase = true) ||
                        location.any { it.isISOControl() || it.isWhitespace() }
                    ) {
                        throw IOException(tr("Redirect non HTTPS rifiutato."))
                    }
                    redirectLocation = location
                } else if (status !in 200..299) {
                    throw IOException(friendlyDownloadHttpError(status))
                } else {
                    val contentLength = http.contentLengthLong
                    if (contentLength > MAX_APK_BYTES) {
                        throw IOException(tr("Pacchetto APK troppo grande (limite 80 MB)."))
                    }
                    val declaredTotal = contentLength.takeIf { it > 0L }
                        ?: update.sizeBytes?.takeIf { it in 1L..MAX_APK_BYTES }

                    val appContext = context.applicationContext ?: context
                    val updatesDir = File(appContext.cacheDir, UPDATES_SUBDIR)
                    if (!updatesDir.exists() && !updatesDir.mkdirs()) {
                        throw IOException(tr("Impossibile preparare la cartella aggiornamenti."))
                    }
                    val partFile = File(updatesDir, APK_PART_NAME)
                    val finalFile = File(updatesDir, APK_FINAL_NAME)
                    if (partFile.exists()) {
                        partFile.delete()
                    }

                    val digest = MessageDigest.getInstance("SHA-256")
                    val buffer = ByteArray(DOWNLOAD_BUFFER_BYTES)
                    val magic = ByteArray(4)
                    var magicFilled = 0
                    var totalRead = 0L
                    var lastPct = -1
                    var lastProgressNs = 0L

                    try {
                        http.inputStream.use { input ->
                            FileOutputStream(partFile).use { output ->
                                while (true) {
                                    currentCoroutineContext().ensureActive()
                                    val read = input.read(buffer)
                                    if (read < 0) break
                                    if (read == 0) continue

                                    totalRead += read.toLong()
                                    if (totalRead > MAX_APK_BYTES) {
                                        throw IOException(tr("Pacchetto APK oltre il limite di 80 MB."))
                                    }

                                    if (magicFilled < 4) {
                                        val needed = minOf(4 - magicFilled, read)
                                        System.arraycopy(buffer, 0, magic, magicFilled, needed)
                                        magicFilled += needed
                                        if (magicFilled == 4 && !isZipMagic(magic)) {
                                            throw IOException(tr("File scaricato non valido (non è un APK)."))
                                        }
                                    }

                                    digest.update(buffer, 0, read)
                                    output.write(buffer, 0, read)

                                    if (declaredTotal != null) {
                                        val pct = ((totalRead * 100L) / declaredTotal)
                                            .toInt()
                                            .coerceIn(0, 99)
                                        val nowNs = System.nanoTime()
                                        if (pct != lastPct &&
                                            (pct - lastPct >= 2 || nowNs - lastProgressNs >= PROGRESS_INTERVAL_NS)
                                        ) {
                                            lastPct = pct
                                            lastProgressNs = nowNs
                                            onProgress(pct)
                                        }
                                    }
                                }
                                output.flush()
                            }
                        }

                        currentCoroutineContext().ensureActive()

                        if (magicFilled < 4 || !isZipMagic(magic)) {
                            throw IOException(tr("File scaricato incompleto o non è un APK valido."))
                        }
                        if (contentLength > 0L && totalRead != contentLength) {
                            throw IOException(tr("Download incompleto."))
                        }
                        if (update.sizeBytes != null && update.sizeBytes > 0L && totalRead != update.sizeBytes) {
                            throw IOException(tr("Dimensione APK diversa da quella attesa."))
                        }

                        if (expectedSha256 != null) {
                            val actualHex = toLowerHex(digest.digest())
                            val match = MessageDigest.isEqual(
                                actualHex.toByteArray(Charsets.US_ASCII),
                                expectedSha256.toByteArray(Charsets.US_ASCII),
                            )
                            if (!match) {
                                throw IOException(tr("Verifica integrità SHA-256 fallita."))
                            }
                        }

                        if (!partFile.renameTo(finalFile)) {
                            if (finalFile.exists()) {
                                finalFile.delete()
                            }
                            if (!partFile.renameTo(finalFile)) {
                                throw IOException(tr("Impossibile finalizzare il file APK."))
                            }
                        }
                    } catch (e: CancellationException) {
                        partFile.delete()
                        throw e
                    } catch (e: Throwable) {
                        partFile.delete()
                        if (!currentCoroutineContext().isActive) {
                            throw CancellationException(tr("Download annullato"))
                        }
                        throw e
                    }

                    onProgress(100)
                    return@withContext finalFile
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: IOException) {
                if (!currentCoroutineContext().isActive) {
                    throw CancellationException(tr("Download annullato"))
                }
                throw e
            } finally {
                cancelHandle?.dispose()
                conn?.disconnect()
            }

            // Always strip Authorization on every redirect so GitHub tokens are never sent to CDN/S3.
            sendAuth = false
            currentUrl = validateDownloadUrl(
                rawUrl = redirectLocation,
                allowPrivateHttp = false,
            )
            redirects += 1
        }
        throw IOException(tr("Troppi redirect durante il download."))
    }

    fun launchApkInstall(
        context: Context,
        apkFile: File,
        expectedVersionName: String? = null,
        expectedSha256: String? = null,
    ): InstallResult {
        if (!apkFile.isFile || apkFile.length() < 4L) {
            clearPendingInstall()
            return InstallResult.Error(tr("Pacchetto APK non trovato."))
        }
        val cleanExpectedSha = if (expectedSha256 != null) {
            normalizeSha256Hex(expectedSha256) ?: run {
                clearPendingInstall()
                return InstallResult.Error(tr("Checksum SHA-256 atteso non valido."))
            }
        } else {
            null
        }
        val appContext = context.applicationContext ?: context
        val pm = appContext.packageManager

        val archiveInfo = getArchivePackageInfoWithSigners(pm, apkFile.absolutePath)
        if (archiveInfo == null || archiveInfo.packageName != appContext.packageName) {
            clearPendingInstall()
            return InstallResult.Error(tr("Pacchetto APK non valido per Velox."))
        }

        val installedInfo = getInstalledPackageInfoWithSigners(pm, appContext.packageName)
            ?: return InstallResult.Error(tr("Impossibile verificare i dati dell'app installata."))
        val currentVerName = installedInfo.versionName?.trim().takeUnless { it.isNullOrEmpty() } ?: "0.0.0"
        val currentVersionCode = PackageInfoCompat.getLongVersionCode(installedInfo)
        val archiveVerName = archiveInfo.versionName?.trim().takeUnless { it.isNullOrEmpty() } ?: "0.0.0"
        val archiveVersionCode = PackageInfoCompat.getLongVersionCode(archiveInfo)

        if (archiveVersionCode <= currentVersionCode ||
            !isNewerUpdate(currentVerName, currentVersionCode, archiveVerName, archiveVersionCode)
        ) {
            clearPendingInstall()
            val cleanArchiveVer = archiveVerName.removePrefix("v").removePrefix("V")
            val cleanCurrentVer = currentVerName.removePrefix("v").removePrefix("V")
            return InstallResult.Error(
                trf(
                    "Il file scaricato contiene la v%s (versione %d), non più recente della v%s installata. Riprova tra poco o aggiorna da GitHub.",
                    cleanArchiveVer,
                    archiveVersionCode,
                    cleanCurrentVer,
                ),
            )
        }

        val expectedClean = expectedVersionName?.trim()?.takeIf { it.isNotEmpty() }
        if (expectedClean != null) {
            val archiveSemver = parseSemver(archiveVerName)
            val expectedSemver = parseSemver(expectedClean)
            if (archiveSemver != null && expectedSemver != null && archiveSemver < expectedSemver) {
                clearPendingInstall()
                val cleanArchiveVer = archiveVerName.removePrefix("v").removePrefix("V")
                val cleanLabel = expectedClean.removePrefix("v").removePrefix("V")
                return InstallResult.Error(
                    trf(
                        "Il file scaricato contiene la v%s invece della v%s attesa. Riprova tra poco o aggiorna da GitHub.",
                        cleanArchiveVer,
                        cleanLabel,
                    ),
                )
            }
        }

        val installedSigners = extractSignerSha256Set(installedInfo)
        val archiveSigners = extractSignerSha256Set(archiveInfo)
        if (installedSigners.isEmpty() || archiveSigners.isEmpty() || installedSigners != archiveSigners) {
            clearPendingInstall()
            return InstallResult.Error(
                tr("Firma APK diversa da quella installata: disinstalla Velox e installa manualmente l'APK da GitHub."),
            )
        }

        if (!pm.canRequestPackageInstalls()) {
            synchronized(pendingInstallLock) {
                pendingInstallApkPath = apkFile.absolutePath
                pendingInstallExpectedVersion = expectedClean
                pendingInstallExpectedSha256 = cleanExpectedSha
            }
            val settingsIntent = Intent(
                Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                Uri.fromParts("package", appContext.packageName, null),
            ).apply {
                if (context !is Activity) {
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
            }
            return try {
                context.startActivity(settingsIntent)
                InstallResult.NeedsInstallPermission
            } catch (_: ActivityNotFoundException) {
                clearPendingInstall()
                InstallResult.Error(tr("Impossibile aprire le impostazioni origini sconosciute."))
            } catch (_: SecurityException) {
                clearPendingInstall()
                InstallResult.Error(tr("Permesso di installazione bloccato dal sistema."))
            }
        }

        clearPendingInstall()
        if (!installCommitInProgress.compareAndSet(false, true)) {
            return InstallResult.Launched
        }
        UpdateInstallBus.publish(UpdateInstallEvent.Idle)

        if (Looper.myLooper() == Looper.getMainLooper()) {
            installScope.launch {
                try {
                    val outcome = commitPackageInstallerOrFallback(
                        appContext = appContext,
                        apkFile = apkFile,
                        expectedSha256 = cleanExpectedSha,
                    )
                    if (outcome is InstallResult.Error) {
                        UpdateInstallBus.publish(UpdateInstallEvent.Failed(outcome.message))
                    }
                } finally {
                    installCommitInProgress.set(false)
                }
            }
            return InstallResult.Launched
        }

        return try {
            val outcome = commitPackageInstallerOrFallback(
                appContext = appContext,
                apkFile = apkFile,
                expectedSha256 = cleanExpectedSha,
            )
            if (outcome is InstallResult.Error) {
                UpdateInstallBus.publish(UpdateInstallEvent.Failed(outcome.message))
            }
            outcome
        } finally {
            installCommitInProgress.set(false)
        }
    }

    private fun verifyFileSha256(file: File, expectedSha256LowerHex: String): Boolean {
        return try {
            val digest = MessageDigest.getInstance("SHA-256")
            val buffer = ByteArray(DOWNLOAD_BUFFER_BYTES)
            FileInputStream(file).use { input ->
                while (true) {
                    val read = input.read(buffer)
                    if (read < 0) break
                    if (read > 0) {
                        digest.update(buffer, 0, read)
                    }
                }
            }
            val actualHex = toLowerHex(digest.digest())
            MessageDigest.isEqual(
                actualHex.toByteArray(Charsets.US_ASCII),
                expectedSha256LowerHex.toByteArray(Charsets.US_ASCII),
            )
        } catch (_: IOException) {
            false
        } catch (_: SecurityException) {
            false
        }
    }

    private fun commitPackageInstallerOrFallback(
        appContext: Context,
        apkFile: File,
        expectedSha256: String?,
    ): InstallResult {
        val installer = appContext.packageManager.packageInstaller
        val apkSize = apkFile.length()
        if (!apkFile.isFile || apkSize < 4L) {
            return InstallResult.Error(tr("Pacchetto APK non trovato."))
        }
        if (expectedSha256 != null && !verifyFileSha256(apkFile, expectedSha256)) {
            cleanupUpdateCache(appContext)
            return InstallResult.Error(tr("Verifica integrità SHA-256 dell'APK fallita prima dell'installazione."))
        }

        val params = PackageInstaller.SessionParams(
            PackageInstaller.SessionParams.MODE_FULL_INSTALL,
        ).apply {
            setAppPackageName(appContext.packageName)
            setSize(apkSize)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED)
            }
        }

        var sessionId = -1
        var session: PackageInstaller.Session? = null
        try {
            sessionId = installer.createSession(params)
            session = installer.openSession(sessionId)
            session.openWrite(APK_FINAL_NAME, 0L, apkSize).use { out ->
                FileInputStream(apkFile).use { input ->
                    val buffer = ByteArray(DOWNLOAD_BUFFER_BYTES)
                    while (true) {
                        val read = input.read(buffer)
                        if (read < 0) break
                        if (read > 0) {
                            out.write(buffer, 0, read)
                        }
                    }
                }
                session.fsync(out)
            }

            val callbackIntent = Intent(appContext, UpdateInstallReceiver::class.java).apply {
                action = UpdateInstallReceiver.ACTION_INSTALL_RESULT
            }
            val pendingFlags = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE
            } else {
                PendingIntent.FLAG_UPDATE_CURRENT
            }
            val pendingIntent = PendingIntent.getBroadcast(
                appContext,
                sessionId,
                callbackIntent,
                pendingFlags,
            )
            session.commit(pendingIntent.intentSender)
            session.close()
            session = null
            return InstallResult.Launched
        } catch (_: IOException) {
            abandonSessionQuietly(installer, session, sessionId)
            session = null
            return launchFallbackActionViewInstall(appContext, apkFile)
        } catch (_: SecurityException) {
            abandonSessionQuietly(installer, session, sessionId)
            session = null
            return launchFallbackActionViewInstall(appContext, apkFile)
        } catch (_: IllegalArgumentException) {
            abandonSessionQuietly(installer, session, sessionId)
            session = null
            return launchFallbackActionViewInstall(appContext, apkFile)
        } catch (_: IllegalStateException) {
            abandonSessionQuietly(installer, session, sessionId)
            session = null
            return launchFallbackActionViewInstall(appContext, apkFile)
        } catch (_: RuntimeException) {
            abandonSessionQuietly(installer, session, sessionId)
            session = null
            return launchFallbackActionViewInstall(appContext, apkFile)
        } finally {
            try {
                session?.close()
            } catch (_: RuntimeException) {
                // Best-effort session cleanup.
            }
        }
    }

    private fun abandonSessionQuietly(
        installer: PackageInstaller,
        session: PackageInstaller.Session?,
        sessionId: Int,
    ) {
        try {
            session?.abandon()
        } catch (_: RuntimeException) {
            // Best-effort abandon.
        }
        try {
            session?.close()
        } catch (_: RuntimeException) {
            // Best-effort close.
        }
        if (sessionId >= 0) {
            try {
                installer.abandonSession(sessionId)
            } catch (_: RuntimeException) {
                // Already abandoned or unknown.
            }
        }
    }

    private fun launchFallbackActionViewInstall(
        appContext: Context,
        apkFile: File,
    ): InstallResult {
        val apkUri = try {
            FileProvider.getUriForFile(
                appContext,
                "${appContext.packageName}.fileprovider",
                apkFile,
            )
        } catch (_: IllegalArgumentException) {
            return InstallResult.Error(tr("Percorso APK non condivisibile con FileProvider."))
        }

        val installIntent = Intent(Intent.ACTION_VIEW).apply {
            setDataAndType(apkUri, "application/vnd.android.package-archive")
            clipData = ClipData.newRawUri("Velox Update", apkUri)
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }

        if (Looper.myLooper() == Looper.getMainLooper()) {
            return startFallbackInstallActivity(appContext, installIntent)
        }

        val outcome = arrayOf<InstallResult?>(null)
        val started = AtomicBoolean(false)
        val latch = java.util.concurrent.CountDownLatch(1)
        mainHandler.post {
            try {
                if (started.compareAndSet(false, true)) {
                    outcome[0] = startFallbackInstallActivity(appContext, installIntent)
                }
            } finally {
                latch.countDown()
            }
        }
        return try {
            if (latch.await(2_000L, java.util.concurrent.TimeUnit.MILLISECONDS)) {
                outcome[0] ?: InstallResult.Error(tr("Installazione interrotta."))
            } else if (started.compareAndSet(false, true)) {
                startFallbackInstallActivity(appContext, installIntent)
            } else {
                outcome[0] ?: InstallResult.Launched
            }
        } catch (_: InterruptedException) {
            Thread.currentThread().interrupt()
            InstallResult.Error(tr("Installazione interrotta."))
        }
    }

    private fun startFallbackInstallActivity(
        appContext: Context,
        installIntent: Intent,
    ): InstallResult = try {
        appContext.startActivity(installIntent)
        InstallResult.Launched
    } catch (_: ActivityNotFoundException) {
        InstallResult.Error(tr("Installer di sistema non disponibile."))
    } catch (_: SecurityException) {
        InstallResult.Error(tr("Installazione bloccata dal sistema."))
    }

    private fun getInstalledPackageInfoWithSigners(
        pm: PackageManager,
        pkgName: String,
    ): PackageInfo? {
        return try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                pm.getPackageInfo(
                    pkgName,
                    PackageManager.PackageInfoFlags.of(PackageManager.GET_SIGNING_CERTIFICATES.toLong()),
                )
            } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                @Suppress("DEPRECATION")
                pm.getPackageInfo(pkgName, PackageManager.GET_SIGNING_CERTIFICATES)
            } else {
                @Suppress("DEPRECATION")
                pm.getPackageInfo(pkgName, PackageManager.GET_SIGNATURES)
            }
        } catch (_: PackageManager.NameNotFoundException) {
            null
        } catch (_: RuntimeException) {
            null
        }
    }

    private fun getArchivePackageInfoWithSigners(
        pm: PackageManager,
        apkPath: String,
    ): PackageInfo? {
        return try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                pm.getPackageArchiveInfo(
                    apkPath,
                    PackageManager.PackageInfoFlags.of(PackageManager.GET_SIGNING_CERTIFICATES.toLong()),
                )
            } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                @Suppress("DEPRECATION")
                pm.getPackageArchiveInfo(apkPath, PackageManager.GET_SIGNING_CERTIFICATES)
            } else {
                @Suppress("DEPRECATION")
                pm.getPackageArchiveInfo(apkPath, PackageManager.GET_SIGNATURES)
            }
        } catch (_: RuntimeException) {
            null
        }
    }

    private fun extractSignerSha256Set(info: PackageInfo): Set<String> {
        val signatures: Array<Signature>? = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            val signingInfo = info.signingInfo
            if (signingInfo == null) {
                null
            } else if (signingInfo.hasMultipleSigners()) {
                signingInfo.apkContentsSigners
            } else {
                signingInfo.signingCertificateHistory?.takeIf { it.isNotEmpty() }
                    ?: signingInfo.apkContentsSigners
            }
        } else {
            @Suppress("DEPRECATION")
            info.signatures
        }
        if (signatures.isNullOrEmpty()) return emptySet()

        val digest = MessageDigest.getInstance("SHA-256")
        val out = HashSet<String>(signatures.size)
        for (sig in signatures) {
            digest.reset()
            out.add(toLowerHex(digest.digest(sig.toByteArray())))
        }
        return out
    }

    private suspend fun probePcUpdateServer(ip: String): SourceProbeResult {
        val manifestUrl = "http://$ip:$PC_UPDATE_PORT$PC_MANIFEST_PATH"
        val body = when (
            val fetch = fetchJsonText(
                urlStr = manifestUrl,
                connectTimeoutMs = PC_CONNECT_TIMEOUT_MS,
                readTimeoutMs = PC_READ_TIMEOUT_MS,
                maxBytes = MAX_PC_MANIFEST_BYTES,
                accept = "application/json",
                bearerToken = null,
            )
        ) {
            is JsonFetchResult.Ok -> fetch.body
            is JsonFetchResult.HttpError -> return SourceProbeResult.Failed(fetch.code)
            JsonFetchResult.NetworkError -> return SourceProbeResult.Failed(null)
        }

        val root = try {
            JSONObject(body)
        } catch (_: JSONException) {
            return SourceProbeResult.Failed(null)
        }

        val rawVersion = root.optNonNullString("android_version")
            ?: root.optNonNullString("version")
            ?: return SourceProbeResult.Failed(null)
        val versionName = normalizeVersionLabel(rawVersion) ?: return SourceProbeResult.Failed(null)
        val versionCode = root.optPositiveLong("android_version_code")

        val relPath = root.optNonNullString("android_url") ?: return SourceProbeResult.Failed(null)
        if (!isSafePcUpdatePath(relPath)) return SourceProbeResult.Failed(null)

        // Mandatory SHA-256 for local HTTP peer updates so unverified APKs are never accepted.
        val rawSha = root.optNonNullString("android_sha256") ?: return SourceProbeResult.Failed(null)
        val sha256 = normalizeSha256Hex(rawSha) ?: return SourceProbeResult.Failed(null)

        val rawSize = root.optPositiveLong("android_size")
        if (rawSize != null && rawSize > MAX_APK_BYTES) return SourceProbeResult.Failed(null)

        val sourceLabel = if (isTailscaleCgnatIpv4(ip)) "PC Tailscale" else "PC LAN"
        return SourceProbeResult.Ok(
            AvailableAppUpdate(
                versionName = versionName,
                versionCode = versionCode,
                downloadUrl = "http://$ip:$PC_UPDATE_PORT$relPath",
                sha256 = sha256,
                sizeBytes = rawSize,
                sourceLabel = sourceLabel,
                useGitHubAuth = false,
            ),
        )
    }

    private suspend fun fetchCloudLatestRelease(
        currentVer: String,
        currentCode: Long,
    ): SourceProbeResult {
        val body = when (
            val fetch = fetchJsonText(
                urlStr = CLOUD_LATEST_RELEASE_URL,
                connectTimeoutMs = CLOUD_CONNECT_TIMEOUT_MS,
                readTimeoutMs = CLOUD_READ_TIMEOUT_MS,
                maxBytes = MAX_CLOUD_JSON_BYTES,
                accept = "application/json",
                bearerToken = null,
            )
        ) {
            is JsonFetchResult.Ok -> fetch.body
            is JsonFetchResult.HttpError -> return SourceProbeResult.Failed(fetch.code)
            JsonFetchResult.NetworkError -> return SourceProbeResult.Failed(null)
        }
        return parseCloudLatestReleaseBody(body, currentVer, currentCode)
    }

    private fun parseCloudLatestReleaseBody(
        body: String,
        currentVer: String,
        currentCode: Long,
    ): SourceProbeResult {
        val root = try {
            JSONObject(body)
        } catch (_: JSONException) {
            return SourceProbeResult.Failed(null)
        }
        if (!root.optBoolean("ok", false)) {
            return SourceProbeResult.Failed(null)
        }

        val androidUrl = root.optNonNullString("android_url")
            ?: return SourceProbeResult.Ok(null)
        if (!isValidCloudApkDownloadUrl(androidUrl)) {
            return SourceProbeResult.Failed(null)
        }

        val rawSha = root.optNonNullString("android_sha256")
            ?: return SourceProbeResult.Failed(null)
        val sha256 = normalizeStrictHex64(rawSha)
            ?: return SourceProbeResult.Failed(null)

        val rawVersion = root.optNonNullString("android_version")
            ?: root.optNonNullString("version")
            ?: root.optNonNullString("tag")
            ?: return SourceProbeResult.Failed(null)
        val versionName = normalizeVersionLabel(rawVersion)
            ?: return SourceProbeResult.Failed(null)

        val rawCode = if (root.has("android_version_code") && !root.isNull("android_version_code")) {
            root.optLong("android_version_code", -1L)
        } else {
            0L
        }
        if (rawCode < 0L) {
            return SourceProbeResult.Failed(null)
        }

        val versionCode: Long?
        if (rawCode > 0L) {
            if (rawCode <= currentCode) {
                return SourceProbeResult.Ok(null)
            }
            if (!isNewerUpdate(currentVer, currentCode, versionName, rawCode)) {
                return SourceProbeResult.Ok(null)
            }
            versionCode = rawCode
        } else {
            if (!isNewerUpdate(currentVer, currentCode, versionName, null)) {
                return SourceProbeResult.Ok(null)
            }
            versionCode = null
        }

        val rawSize = root.optPositiveLong("android_size")
        if (rawSize != null && rawSize > MAX_APK_BYTES) {
            return SourceProbeResult.Failed(null)
        }

        return SourceProbeResult.Ok(
            AvailableAppUpdate(
                versionName = versionName,
                versionCode = versionCode,
                downloadUrl = androidUrl,
                sha256 = sha256,
                sizeBytes = rawSize,
                sourceLabel = SOURCE_VELOX_CLOUD,
                useGitHubAuth = false,
            ),
        )
    }

    private fun isValidCloudApkDownloadUrl(rawUrl: String): Boolean {
        if (!rawUrl.startsWith(ALLOWED_CLOUD_APK_URL_PREFIX)) return false
        if (rawUrl.length <= ALLOWED_CLOUD_APK_URL_PREFIX.length || rawUrl.length > 512) return false
        if (rawUrl.any {
                it.isISOControl() || it.isWhitespace() || it == '\\' || it == '@' || it == '?' || it == '#'
            }
        ) {
            return false
        }
        if (".." in rawUrl) return false
        val parsed = try {
            URL(rawUrl)
        } catch (_: IOException) {
            return false
        } catch (_: IllegalArgumentException) {
            return false
        }
        return parsed.protocol.equals("https", ignoreCase = true) &&
            parsed.host.equals("github.com", ignoreCase = true) &&
            parsed.port == -1 &&
            parsed.userInfo == null &&
            parsed.path.startsWith("/cosminministeri/velox/releases/download/")
    }

    private fun normalizeStrictHex64(raw: String): String? {
        val trimmed = raw.trim()
        if (trimmed.length != 64) return null
        val lower = trimmed.lowercase(Locale.US)
        for (ch in lower) {
            if (ch !in '0'..'9' && ch !in 'a'..'f') return null
        }
        return lower
    }

    private suspend fun fetchGitHubLatestRelease(token: String?): SourceProbeResult {
        val body = when (
            val fetch = fetchJsonText(
                urlStr = GITHUB_LATEST_RELEASE_URL,
                connectTimeoutMs = GITHUB_CONNECT_TIMEOUT_MS,
                readTimeoutMs = GITHUB_READ_TIMEOUT_MS,
                maxBytes = MAX_GITHUB_JSON_BYTES,
                accept = "application/vnd.github+json",
                bearerToken = token,
            )
        ) {
            is JsonFetchResult.Ok -> fetch.body
            is JsonFetchResult.HttpError -> return SourceProbeResult.Failed(fetch.code)
            JsonFetchResult.NetworkError -> return SourceProbeResult.Failed(null)
        }

        val root = try {
            JSONObject(body)
        } catch (_: JSONException) {
            return SourceProbeResult.Failed(null)
        }

        if (root.optBoolean("draft", false)) return SourceProbeResult.Ok(null)
        val tagName = root.optNonNullString("tag_name") ?: return SourceProbeResult.Failed(null)
        val versionName = normalizeVersionLabel(tagName) ?: return SourceProbeResult.Failed(null)
        val assets = root.optJSONArray("assets") ?: return SourceProbeResult.Ok(null)

        var preferredAsset: JSONObject? = null
        var fallbackApkAsset: JSONObject? = null
        for (i in 0 until assets.length()) {
            val asset = assets.optJSONObject(i) ?: continue
            val name = asset.optNonNullString("name") ?: continue
            if (!name.endsWith(".apk", ignoreCase = true)) continue
            if (name.equals(PREFERRED_APK_NAME, ignoreCase = true)) {
                preferredAsset = asset
                break
            }
            if (fallbackApkAsset == null) {
                fallbackApkAsset = asset
            }
        }

        val chosen = preferredAsset ?: fallbackApkAsset ?: return SourceProbeResult.Ok(null)
        val sizeBytes = chosen.optPositiveLong("size")
        if (sizeBytes != null && sizeBytes > MAX_APK_BYTES) return SourceProbeResult.Ok(null)

        val apiAssetUrl = chosen.optNonNullString("url")
            ?.takeIf { it.startsWith("https://$GITHUB_API_HOST/", ignoreCase = true) }
        val browserUrl = chosen.optNonNullString("browser_download_url")
            ?.takeIf { it.startsWith("https://", ignoreCase = true) }

        val (downloadUrl, useAuth) = if (token != null && apiAssetUrl != null) {
            apiAssetUrl to true
        } else if (browserUrl != null) {
            browserUrl to false
        } else {
            return SourceProbeResult.Ok(null)
        }

        val sha256 = chosen.optNonNullString("digest")
            ?.takeIf { it.startsWith("sha256:", ignoreCase = true) }
            ?.let(::normalizeSha256Hex)

        return SourceProbeResult.Ok(
            AvailableAppUpdate(
                versionName = versionName,
                versionCode = null,
                downloadUrl = downloadUrl,
                sha256 = sha256,
                sizeBytes = sizeBytes,
                sourceLabel = "GitHub",
                useGitHubAuth = useAuth,
            ),
        )
    }

    private suspend fun fetchJsonText(
        urlStr: String,
        connectTimeoutMs: Int,
        readTimeoutMs: Int,
        maxBytes: Int,
        accept: String,
        bearerToken: String?,
    ): JsonFetchResult {
        var conn: HttpURLConnection? = null
        var cancelHandle: kotlinx.coroutines.DisposableHandle? = null
        return try {
            val url = URL(urlStr)
            val http = (url.openConnection() as? HttpURLConnection)
                ?: return JsonFetchResult.NetworkError
            conn = http
            cancelHandle = currentCoroutineContext().job.invokeOnCompletion { cause ->
                if (cause != null) {
                    try {
                        http.disconnect()
                    } catch (_: RuntimeException) {
                        // Best-effort abort on coroutine cancellation.
                    }
                }
            }
            http.requestMethod = "GET"
            http.connectTimeout = connectTimeoutMs
            http.readTimeout = readTimeoutMs
            http.useCaches = false
            http.instanceFollowRedirects = false
            http.setRequestProperty("User-Agent", USER_AGENT)
            http.setRequestProperty("Accept", accept)
            if (bearerToken != null &&
                url.protocol.equals("https", ignoreCase = true) &&
                url.host.equals(GITHUB_API_HOST, ignoreCase = true)
            ) {
                http.setRequestProperty("Authorization", "Bearer $bearerToken")
            }

            val status = http.responseCode
            if (status !in 200..299) return JsonFetchResult.HttpError(status)

            val text = http.inputStream.use { input ->
                val out = ByteArrayOutputStream()
                val chunk = ByteArray(4096)
                var total = 0
                while (currentCoroutineContext().isActive) {
                    val read = input.read(chunk)
                    if (read < 0) break
                    if (read == 0) continue
                    if (total + read > maxBytes) {
                        return JsonFetchResult.NetworkError
                    }
                    out.write(chunk, 0, read)
                    total += read
                }
                out.toString(Charsets.UTF_8.name())
            }
            currentCoroutineContext().ensureActive()
            JsonFetchResult.Ok(text)
        } catch (e: CancellationException) {
            throw e
        } catch (_: IOException) {
            JsonFetchResult.NetworkError
        } catch (_: SecurityException) {
            JsonFetchResult.NetworkError
        } catch (_: IllegalArgumentException) {
            JsonFetchResult.NetworkError
        } finally {
            cancelHandle?.dispose()
            conn?.disconnect()
        }
    }

    private fun pickBestNewerCandidate(
        candidates: List<AvailableAppUpdate>,
        currentVer: String,
        currentCode: Long,
    ): AvailableAppUpdate? {
        var best: AvailableAppUpdate? = null
        for (cand in candidates) {
            if (!isNewerUpdate(currentVer, currentCode, cand.versionName, cand.versionCode)) {
                continue
            }
            if (best == null || isStrictlyNewerCandidate(cand, best)) {
                best = cand
            }
        }
        return best
    }

    private fun isStrictlyNewerCandidate(
        cand: AvailableAppUpdate,
        baseline: AvailableAppUpdate,
    ): Boolean {
        val cSem = parseSemver(cand.versionName)
        val bSem = parseSemver(baseline.versionName)
        if (cSem != null && bSem != null) {
            val cmp = cSem.compareTo(bSem)
            if (cmp != 0) return cmp > 0
        }
        val cCode = cand.versionCode
        val bCode = baseline.versionCode
        return cCode != null && bCode != null && cCode > bCode
    }

    private fun validateDownloadUrl(rawUrl: String, allowPrivateHttp: Boolean): URL {
        val url = try {
            URL(rawUrl.trim())
        } catch (_: IOException) {
            throw IOException(tr("URL aggiornamento non valido."))
        } catch (_: IllegalArgumentException) {
            throw IOException(tr("URL aggiornamento non valido."))
        }
        val scheme = url.protocol.lowercase(Locale.US)
        if (scheme == "https") {
            if (url.host.isNullOrBlank()) {
                throw IOException(tr("Host HTTPS non valido."))
            }
            return url
        }
        if (scheme == "http" && allowPrivateHttp) {
            val host = normalizeAllowedPrivateIpv4(url.host)
                ?: throw IOException(tr("Download HTTP consentito solo su IP LAN o Tailscale."))
            if (url.port != PC_UPDATE_PORT || !isSafePcUpdatePath(url.path)) {
                throw IOException(tr("Percorso aggiornamento locale non valido."))
            }
            return URL("http", host, PC_UPDATE_PORT, url.path)
        }
        throw IOException(tr("Protocollo download non consentito."))
    }

    private fun isSafePcUpdatePath(path: String): Boolean {
        if (!path.startsWith(PC_UPDATE_PATH_PREFIX)) return false
        if (path.length <= PC_UPDATE_PATH_PREFIX.length || path.length > 160) return false
        if (".." in path || "//" in path || "\\" in path) return false
        for (ch in path) {
            val allowed = ch in 'a'..'z' ||
                ch in 'A'..'Z' ||
                ch in '0'..'9' ||
                ch == '/' || ch == '.' || ch == '_' || ch == '-'
            if (!allowed) return false
        }
        return true
    }

    private fun parseIpv4Bytes(raw: String?): ByteArray? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.length < 7 || trimmed.length > 15) return null
        val parts = trimmed.split('.')
        if (parts.size != 4) return null
        val out = ByteArray(4)
        for (i in 0 until 4) {
            val part = parts[i]
            if (part.isEmpty() || part.length > 3) return null
            if (part.length > 1 && part[0] == '0') return null
            var value = 0
            for (ch in part) {
                if (ch !in '0'..'9') return null
                value = value * 10 + (ch - '0')
            }
            if (value !in 0..255) return null
            out[i] = value.toByte()
        }
        return out
    }

    private fun normalizeAllowedPrivateIpv4(raw: String?): String? {
        val bytes = parseIpv4Bytes(raw) ?: return null
        val b0 = bytes[0].toInt() and 0xFF
        val b1 = bytes[1].toInt() and 0xFF
        val b2 = bytes[2].toInt() and 0xFF
        val b3 = bytes[3].toInt() and 0xFF
        val isPrivateOrTailscale = b0 == 10 ||
            (b0 == 172 && b1 in 16..31) ||
            (b0 == 192 && b1 == 168) ||
            (b0 == 100 && b1 in 64..127)
        if (!isPrivateOrTailscale) return null
        return "$b0.$b1.$b2.$b3"
    }

    private fun isTailscaleCgnatIpv4(ip: String): Boolean {
        val bytes = parseIpv4Bytes(ip) ?: return false
        val b0 = bytes[0].toInt() and 0xFF
        val b1 = bytes[1].toInt() and 0xFF
        return b0 == 100 && b1 in 64..127
    }

    private fun normalizeVersionLabel(raw: String): String? {
        val cleaned = raw.trim()
            .removePrefix("v")
            .removePrefix("V")
            .trim()
        if (cleaned.isEmpty() || cleaned.length > 32) return null
        if (cleaned.any { it.isISOControl() || it.isWhitespace() }) return null
        return cleaned
    }

    private fun normalizeSha256Hex(raw: String): String? {
        val lower = raw.trim().lowercase(Locale.US)
        val stripped = if (lower.startsWith("sha256:")) lower.substring(7).trim() else lower
        if (stripped.length != 64) return null
        for (ch in stripped) {
            if (ch !in '0'..'9' && ch !in 'a'..'f') return null
        }
        return stripped
    }

    private fun parseNonNegativeInt(raw: String): Int? {
        if (raw.isEmpty() || raw.length > 9) return null
        var value = 0
        for (ch in raw) {
            if (ch !in '0'..'9') return null
            value = value * 10 + (ch - '0')
        }
        return value
    }

    private fun isZipMagic(bytes: ByteArray): Boolean {
        return bytes.size >= 4 &&
            bytes[0] == 0x50.toByte() &&
            bytes[1] == 0x4B.toByte() &&
            bytes[2] == 0x03.toByte() &&
            bytes[3] == 0x04.toByte()
    }

    private fun toLowerHex(bytes: ByteArray): String {
        val hexChars = "0123456789abcdef"
        val out = CharArray(bytes.size * 2)
        for (i in bytes.indices) {
            val v = bytes[i].toInt() and 0xFF
            out[i * 2] = hexChars[v ushr 4]
            out[i * 2 + 1] = hexChars[v and 0x0F]
        }
        return String(out)
    }

    private fun friendlyDownloadHttpError(status: Int): String = when (status) {
        401, 403 -> trf("Accesso negato (HTTP %d): verifica il GitHub Token.", status)
        404 -> tr("Pacchetto APK non trovato (HTTP 404).")
        429 -> tr("Limite richieste GitHub raggiunto (HTTP 429).")
        else -> trf("Errore download aggiornamento (HTTP %d).", status)
    }

    private fun JSONObject.optNonNullString(key: String): String? {
        if (!has(key) || isNull(key)) return null
        return optString(key, "").trim().takeIf { it.isNotEmpty() }
    }

    private fun JSONObject.optPositiveLong(key: String): Long? {
        if (!has(key) || isNull(key)) return null
        val value = optLong(key, -1L)
        return value.takeIf { it > 0L }
    }

    private val REDIRECT_STATUS_CODES = setOf(301, 302, 303, 307, 308)
}
