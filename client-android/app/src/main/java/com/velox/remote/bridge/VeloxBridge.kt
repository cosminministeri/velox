package com.velox.remote.bridge

import com.velox.remote.ffi.FfiException
import com.velox.remote.ffi.FfiPairingInfo
import com.velox.remote.ffi.ProbeReport
import com.velox.remote.ffi.coreVersion
import com.velox.remote.ffi.defaultPort as ffiDefaultPort
import com.velox.remote.ffi.maxDatagramPayload
import com.velox.remote.ffi.parsePairingUri
import com.velox.remote.ffi.protocolVersion
import com.velox.remote.ffi.runPacketizerSelfTest
import com.velox.remote.i18n.tr
import kotlinx.coroutines.CancellationException

sealed interface PairingParseResult {
    data class Success(val info: FfiPairingInfo) : PairingParseResult
    data class Error(val message: String) : PairingParseResult
}

data class CoreDiagnostics(
    val loaded: Boolean,
    val coreVersion: String,
    val protocolVersion: Int,
    val maxPayload: Int,
    val defaultPort: Int,
    val errorMessage: String?,
)

data class SelfTestResult(
    val ok: Boolean,
    val fragmentCount: Int,
    val bytesVerified: Int,
    val requestedBytes: Int,
    val elapsedMs: Double,
    val summary: String,
    val errorMessage: String? = null,
)

object VeloxBridge {
    @Volatile
    private var cachedSuccess: CoreDiagnostics? = null
    private val loadLock = Any()

    fun loadDiagnostics(): CoreDiagnostics {
        cachedSuccess?.let { return it }
        return synchronized(loadLock) {
            cachedSuccess?.let { return it }
            val result = queryDiagnostics()
            if (result.loaded) {
                cachedSuccess = result
            }
            result
        }
    }

    fun parsePairingUriSafe(uri: String): PairingParseResult {
        val trimmed = uri.trim()
        if (trimmed.isEmpty()) {
            return PairingParseResult.Error(tr("URI di abbinamento vuoto"))
        }
        return try {
            PairingParseResult.Success(parsePairingUri(trimmed))
        } catch (e: CancellationException) {
            throw e
        } catch (e: FfiException) {
            PairingParseResult.Error(formatFfiError(e))
        } catch (e: LinkageError) {
            PairingParseResult.Error(formatThrowable(e))
        } catch (e: RuntimeException) {
            PairingParseResult.Error(formatThrowable(e))
        }
    }

    fun formatFfiError(error: Throwable): String {
        val raw = error.message?.trim().orEmpty()
        val stripped = raw.removePrefix("detail=").removePrefix("message=").trim()
        if (stripped.isNotEmpty()) return stripped
        return formatThrowable(error)
    }

    fun runSelfTest(bytes: Int): SelfTestResult {
        if (bytes <= 0) {
            return SelfTestResult(
                ok = false,
                fragmentCount = 0,
                bytesVerified = 0,
                requestedBytes = bytes,
                elapsedMs = 0.0,
                summary = tr("Dimensione payload non valida"),
                errorMessage = tr("La dimensione del payload deve essere maggiore di 0 byte"),
            )
        }

        val startNs = System.nanoTime()
        return try {
            val report: ProbeReport = runPacketizerSelfTest(bytes.toUInt())
            val elapsedMs = (System.nanoTime() - startNs) / 1_000_000.0
            val fragments = report.fragmentCount.coerceAtMost(Int.MAX_VALUE.toUInt()).toInt()
            val verified = report.bytesVerified.coerceAtMost(Int.MAX_VALUE.toUInt()).toInt()
            SelfTestResult(
                ok = report.ok,
                fragmentCount = fragments,
                bytesVerified = verified,
                requestedBytes = bytes,
                elapsedMs = elapsedMs,
                summary = report.summary,
                errorMessage = if (report.ok) {
                    null
                } else {
                    report.summary.ifBlank { tr("Verifica self-test packetizer fallita") }
                },
            )
        } catch (e: CancellationException) {
            throw e
        } catch (e: LinkageError) {
            selfTestErrorResult(bytes, startNs, e)
        } catch (e: Exception) {
            selfTestErrorResult(bytes, startNs, e)
        }
    }

    private fun selfTestErrorResult(
        bytes: Int,
        startNs: Long,
        error: Throwable,
    ): SelfTestResult {
        val elapsedMs = (System.nanoTime() - startNs) / 1_000_000.0
        return SelfTestResult(
            ok = false,
            fragmentCount = 0,
            bytesVerified = 0,
            requestedBytes = bytes,
            elapsedMs = elapsedMs,
            summary = tr("Esecuzione self-test nativo fallita"),
            errorMessage = formatThrowable(error),
        )
    }

    private fun queryDiagnostics(): CoreDiagnostics {
        return try {
            CoreDiagnostics(
                loaded = true,
                coreVersion = coreVersion(),
                protocolVersion = protocolVersion().toInt(),
                maxPayload = maxDatagramPayload().toInt(),
                defaultPort = ffiDefaultPort().toInt(),
                errorMessage = null,
            )
        } catch (e: CancellationException) {
            throw e
        } catch (e: LinkageError) {
            diagnosticsErrorResult(e)
        } catch (e: Exception) {
            diagnosticsErrorResult(e)
        }
    }

    private fun diagnosticsErrorResult(error: Throwable): CoreDiagnostics {
        return CoreDiagnostics(
            loaded = false,
            coreVersion = tr("non disponibile"),
            protocolVersion = 0,
            maxPayload = 0,
            defaultPort = 0,
            errorMessage = formatThrowable(error),
        )
    }

    private fun formatThrowable(t: Throwable): String {
        var root: Throwable = t
        var depth = 0
        while (depth < 8) {
            val next = root.cause ?: break
            if (next === root) break
            root = next
            depth++
        }
        val typeName = root::class.simpleName ?: "NativeError"
        val message = root.message?.trim().takeIf { !it.isNullOrEmpty() }
        return if (message != null) "$typeName: $message" else typeName
    }
}
