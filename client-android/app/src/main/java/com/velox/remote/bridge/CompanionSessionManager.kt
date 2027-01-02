package com.velox.remote.bridge

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.os.SystemClock
import com.velox.remote.ffi.FfiAetherRemoteInputMode
import com.velox.remote.host.VeloxPhoneLinkService
import com.velox.remote.tile.VeloxTileBridge
import com.velox.remote.ui.TerminalReconnectException
import com.velox.remote.widget.VeloxQuickWidgetProvider
import java.util.Locale
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

/**
 * Live lifecycle state of the process-wide background Phone Link / Companion connection.
 */
sealed interface CompanionLinkState {
    data object Disconnected : CompanionLinkState

    data class Connecting(
        val hostVeloxId: String,
        val hostName: String,
    ) : CompanionLinkState

    data class Connected(
        val hostVeloxId: String,
        val hostName: String,
        val session: ActiveClientSession,
        val promotedToUi: Boolean = false,
    ) : CompanionLinkState

    data class Reconnecting(
        val hostVeloxId: String,
        val hostName: String,
        val attempt: Int,
        val error: String? = null,
    ) : CompanionLinkState
}

/**
 * Outcome of demoting a promoted interactive UI session back to background Companion ownership.
 */
enum class CompanionDemoteResult {
    DEMOTED_LIVE,
    BACKGROUND_RECOVERY_STARTED,
    TERMINATED,
}

/**
 * Process-wide, thread-safe manager keeping a single video-less (`0%` video, `0%` audio,
 * `kvm_only = true`, `REMOTE_MEDIA`) [ActiveClientSession] alive in the background across
 * Activity lifecycle changes and screen locks via [VeloxPhoneLinkService].
 *
 * Powers 24/7 PC Phone integration (Photos, SMS, Contacts, Remote Camera), Notification Bridge
 * (Auto-OTP, Call Pause, Quick Reply), Phone Quick Actions (Ring, DND, Torch, Ringer, Battery),
 * Drop, Clipboard, ReZume, and Notchie with instant 0 ms promotion to `StreamScreen` or
 * `RemoteControllerScreen` and automatic demotion back to `0%` video on exit.
 */
object CompanionSessionManager {
    const val MAX_RECONNECT_ATTEMPTS: Int = 6
    private val RECONNECT_BACKOFF_MS = longArrayOf(
        3_000L,
        6_000L,
        12_000L,
        25_000L,
        25_000L,
        25_000L,
    )
    private const val NETWORK_SETTLE_DELAY_MS = 350L
    private const val INITIAL_CALLBACK_GRACE_MS = 800L

    private val stateLock = Any()
    private val lifecycleMutex = Mutex()
    private val managerScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    private val _state = MutableStateFlow<CompanionLinkState>(CompanionLinkState.Disconnected)
    val state: StateFlow<CompanionLinkState> = _state.asStateFlow()

    private var currentGeneration: Long = 0L
    private var manualDisconnect: Boolean = false
    private var ownedSession: ActiveClientSession? = null
    private var ownedHostVeloxId: String = ""
    private var ownedHostName: String = ""
    private var ownedReconnectFactory: (suspend () -> Result<ActiveClientSession>)? = null
    private var disconnectWatcherJob: Job? = null
    private var reconnectJob: Job? = null
    private var activeNetworkCallback: ConnectivityManager.NetworkCallback? = null
    private var appContextRef: Context? = null

    /**
     * Returns the live Companion [ActiveClientSession] if connected and still open.
     */
    fun currentSession(): ActiveClientSession? = synchronized(stateLock) {
        val sess = ownedSession ?: return@synchronized null
        sess.takeUnless { it.isClosed || it.disconnectReason.value != null }
    }

    /**
     * Returns `true` if [session] is currently owned by [CompanionSessionManager].
     */
    fun isOwnedSession(session: ActiveClientSession?): Boolean {
        if (session == null) return false
        return synchronized(stateLock) {
            val current = ownedSession ?: return@synchronized false
            current === session || current.sessionId == session.sessionId
        }
    }

    /**
     * Returns the connected PC's normalized Velox ID when Companion is live, or `null`.
     */
    fun connectedHostVeloxId(): String? = synchronized(stateLock) {
        val current = _state.value as? CompanionLinkState.Connected ?: return@synchronized null
        if (current.session.isClosed || current.session.disconnectReason.value != null) {
            return@synchronized null
        }
        current.hostVeloxId.trim().takeIf { it.isNotEmpty() }
    }

    /**
     * Returns the active reconnect factory so promoted `StreamScreen` / `RemoteControllerScreen`
     * UI sessions can reuse the exact same multi-path reconnect logic.
     */
    fun currentReconnectFactory(): (suspend () -> Result<ActiveClientSession>)? =
        synchronized(stateLock) { ownedReconnectFactory }

    /**
     * Resolves the preferred saved PC for Companion Auto-Link, prioritizing `★ Preferiti`
     * (`isFavorite == true`) entries first (preferring [autoHostId] among favorites when set),
     * then falling back to [autoHostId].
     */
    fun resolvePreferredAutoLinkFriend(
        friends: List<SavedFriend>,
        autoHostId: String?,
        onlineVeloxIdsLower: Set<String>? = null,
    ): SavedFriend? {
        val pcs = friends.filter { friend ->
            val isPc = !friend.os.equals("android", ignoreCase = true) &&
                !friend.os.equals("ios", ignoreCase = true)
            val isOnlineOk = onlineVeloxIdsLower == null ||
                friend.veloxId.trim().lowercase(Locale.US) in onlineVeloxIdsLower
            isPc && isOnlineOk
        }
        if (pcs.isEmpty()) return null
        val cleanAutoId = autoHostId?.trim()?.takeIf { it.isNotEmpty() }
        val favorites = pcs.filter { it.isFavorite }
        if (favorites.isNotEmpty()) {
            if (cleanAutoId != null) {
                favorites.firstOrNull { it.veloxId.equals(cleanAutoId, ignoreCase = true) }
                    ?.let { return it }
            }
            return favorites.first()
        }
        if (cleanAutoId != null) {
            return pcs.firstOrNull { it.veloxId.equals(cleanAutoId, ignoreCase = true) }
        }
        return null
    }

    /**
     * Transitions state to [CompanionLinkState.Connecting] while an initial Companion link
     * handshake is in progress, returning a generation token to pass to
     * [clearConnectingIfGeneration] on failure/cancellation.
     */
    fun setConnecting(hostVeloxId: String, hostName: String): Long {
        val cleanId = hostVeloxId.trim()
        val cleanName = hostName.trim().ifEmpty { "PC" }
        val gen: Long
        val priorWatcher: Job?
        val priorReconnect: Job?
        val priorNetCb: ConnectivityManager.NetworkCallback?
        val priorCtx: Context?
        synchronized(stateLock) {
            if (_state.value is CompanionLinkState.Connected) {
                // Keep existing healthy Companion session untouched until the new one connects.
                return -1L
            }
            gen = ++currentGeneration
            manualDisconnect = false
            priorWatcher = disconnectWatcherJob
            priorReconnect = reconnectJob
            priorNetCb = activeNetworkCallback
            priorCtx = appContextRef
            disconnectWatcherJob = null
            reconnectJob = null
            activeNetworkCallback = null
            ownedHostVeloxId = cleanId
            ownedHostName = cleanName
            _state.value = CompanionLinkState.Connecting(
                hostVeloxId = cleanId,
                hostName = cleanName,
            )
        }
        priorWatcher?.cancel()
        priorReconnect?.cancel()
        unregisterNetworkCallbackSafe(priorCtx, priorNetCb)
        return gen
    }

    /**
     * Returns `true` if [generation] is still the active Companion connection generation and has
     * not been superseded or manually disconnected.
     */
    fun isGenerationCurrent(generation: Long): Boolean {
        if (generation <= 0L) return false
        return synchronized(stateLock) {
            currentGeneration == generation && !manualDisconnect
        }
    }

    /**
     * Returns `true` if [raw] represents a terminal host/auth/policy disconnect reason that
     * should not trigger background auto-reconnection.
     */
    fun isTerminalReason(raw: String): Boolean = isTerminalDisconnectReason(raw)

    /**
     * Clears a [CompanionLinkState.Connecting] state if no newer connection replaced [generation].
     */
    fun clearConnectingIfGeneration(generation: Long) {
        if (generation <= 0L) return
        synchronized(stateLock) {
            if (currentGeneration == generation && _state.value is CompanionLinkState.Connecting) {
                _state.value = CompanionLinkState.Disconnected
            }
        }
    }

    /**
     * Adopts an already-connected [ActiveClientSession] into background Companion mode
     * (`0%` video, `0%` audio, `kvm_only = true`, `REMOTE_MEDIA`), starts [VeloxPhoneLinkService],
     * syncs Quick Settings Tile + Home Widget, and monitors unexpected drops for bounded
     * exponential-backoff auto-reconnection with instant network-return wakeup.
     *
     * Returns `false` (and closes [session] off-main) if [expectedGeneration] was superseded or
     * manually disconnected while the handshake was in flight.
     */
    fun attachConnectedSession(
        context: Context,
        hostVeloxId: String,
        hostName: String,
        session: ActiveClientSession,
        reconnectFactory: (suspend () -> Result<ActiveClientSession>)?,
        expectedGeneration: Long = -1L,
    ): Boolean {
        val appCtx = context.applicationContext ?: context
        val cleanId = hostVeloxId.trim()
        val cleanName = hostName.trim().ifEmpty { session.hostLabel.ifBlank { "PC" } }

        var rejected = false
        var gen = 0L
        var priorSession: ActiveClientSession? = null
        var priorWatcher: Job? = null
        var priorReconnect: Job? = null
        var priorNetCb: ConnectivityManager.NetworkCallback? = null
        var priorCtx: Context? = null
        synchronized(stateLock) {
            if (expectedGeneration > 0L && (currentGeneration != expectedGeneration || manualDisconnect)) {
                rejected = true
            } else {
                gen = ++currentGeneration
                manualDisconnect = false
                priorSession = ownedSession
                priorWatcher = disconnectWatcherJob
                priorReconnect = reconnectJob
                priorNetCb = activeNetworkCallback
                priorCtx = appContextRef

                disconnectWatcherJob = null
                reconnectJob = null
                activeNetworkCallback = null

                ownedSession = session
                ownedHostVeloxId = cleanId
                ownedHostName = cleanName
                ownedReconnectFactory = reconnectFactory
                appContextRef = appCtx
                _state.value = CompanionLinkState.Connected(
                    hostVeloxId = cleanId,
                    hostName = cleanName,
                    session = session,
                    promotedToUi = false,
                )
            }
        }

        if (rejected) {
            closeSessionOffMain(session)
            return false
        }

        priorWatcher?.cancel()
        priorReconnect?.cancel()
        unregisterNetworkCallbackSafe(priorCtx ?: appCtx, priorNetCb)

        if (priorSession != null && priorSession !== session) {
            closeSessionOffMain(priorSession)
        }

        configureSessionForCompanionMode(appCtx, session)
        VeloxTileBridge.setActiveSession(session.sessionId, cleanName, appCtx)
        VeloxQuickWidgetProvider.refreshAll(appCtx)
        VeloxPhoneLinkService.startOrUpdate(appCtx)

        val watcher = launchDisconnectWatcher(
            appCtx = appCtx,
            generation = gen,
            hostVeloxId = cleanId,
            hostName = cleanName,
            session = session,
            reconnectFactory = reconnectFactory,
        )
        synchronized(stateLock) {
            if (currentGeneration == gen) {
                disconnectWatcherJob = watcher
            } else {
                watcher.cancel()
            }
        }
        return true
    }

    /**
     * Promotes the live background Companion session into an interactive UI session
     * (`StreamScreen` for `FULL_STREAM` or `RemoteControllerScreen` for `TOUCHPAD_ONLY` etc.)
     * with 0 ms QUIC reconnection overhead.
     */
    fun promoteToInteractive(mode: FfiAetherRemoteInputMode): ActiveClientSession? {
        val target: ActiveClientSession
        val appCtx: Context?
        synchronized(stateLock) {
            val current = _state.value as? CompanionLinkState.Connected ?: return null
            val sess = current.session
            if (sess.isClosed || sess.disconnectReason.value != null) {
                return null
            }
            target = sess
            appCtx = appContextRef
            _state.value = current.copy(promotedToUi = true)
        }

        if (mode == FfiAetherRemoteInputMode.FULL_STREAM) {
            target.setKvmOnlyMode(false)
            target.setRemoteInputMode(FfiAetherRemoteInputMode.FULL_STREAM)
        } else {
            target.setKvmOnlyMode(true)
            target.setRemoteInputMode(mode)
        }
        appCtx?.let { VeloxPhoneLinkService.refreshNotification(it) }
        return target
    }

    /**
     * Seamlessly adopts a freshly reconnected session produced by a promoted `StreamScreen` or
     * `RemoteControllerScreen` while keeping `promotedToUi = true` and preventing duplicate
     * background reconnect races.
     */
    fun replacePromotedSession(
        context: Context,
        previousSession: ActiveClientSession,
        newSession: ActiveClientSession,
    ) {
        val appCtx = context.applicationContext ?: context
        val gen: Long
        val hostId: String
        val hostName: String
        val reconnectFactory: (suspend () -> Result<ActiveClientSession>)?
        val priorWatcher: Job?
        val priorReconnect: Job?
        val priorNetCb: ConnectivityManager.NetworkCallback?
        synchronized(stateLock) {
            val owned = ownedSession
            if (owned == null || (owned !== previousSession && owned.sessionId != previousSession.sessionId)) {
                return
            }
            gen = ++currentGeneration
            manualDisconnect = false
            hostId = ownedHostVeloxId
            hostName = ownedHostName.ifBlank { newSession.hostLabel.ifBlank { "PC" } }
            reconnectFactory = ownedReconnectFactory
            priorWatcher = disconnectWatcherJob
            priorReconnect = reconnectJob
            priorNetCb = activeNetworkCallback
            disconnectWatcherJob = null
            reconnectJob = null
            activeNetworkCallback = null
            ownedSession = newSession
            appContextRef = appCtx
            _state.value = CompanionLinkState.Connected(
                hostVeloxId = hostId,
                hostName = hostName,
                session = newSession,
                promotedToUi = true,
            )
        }

        priorWatcher?.cancel()
        priorReconnect?.cancel()
        unregisterNetworkCallbackSafe(appCtx, priorNetCb)

        newSession.initializeContext(appCtx)
        VeloxTileBridge.setActiveSession(newSession.sessionId, hostName, appCtx)
        VeloxPhoneLinkService.startOrUpdate(appCtx)

        val watcher = launchDisconnectWatcher(
            appCtx = appCtx,
            generation = gen,
            hostVeloxId = hostId,
            hostName = hostName,
            session = newSession,
            reconnectFactory = reconnectFactory,
        )
        synchronized(stateLock) {
            if (currentGeneration == gen) {
                disconnectWatcherJob = watcher
            } else {
                watcher.cancel()
            }
        }
    }

    /**
     * Demotes a promoted interactive session back into silent 0% video / 0% audio Companion mode
     * owned by [VeloxPhoneLinkService], or hands over a recoverable network drop to the
     * background reconnect loop.
     */
    fun demoteBackToCompanion(context: Context, session: ActiveClientSession): CompanionDemoteResult {
        val appCtx = context.applicationContext ?: context
        val gen: Long
        val hostName: String
        val isAlive: Boolean
        val shouldTriggerBackgroundRecovery: Boolean
        val hostId: String
        val reconnectFactory: (suspend () -> Result<ActiveClientSession>)?
        var priorWatcherToCancel: Job? = null
        synchronized(stateLock) {
            val current = _state.value as? CompanionLinkState.Connected
                ?: return CompanionDemoteResult.TERMINATED
            val owned = ownedSession ?: return CompanionDemoteResult.TERMINATED
            if (owned !== session && owned.sessionId != session.sessionId) {
                return CompanionDemoteResult.TERMINATED
            }
            gen = currentGeneration
            hostId = current.hostVeloxId
            hostName = current.hostName
            reconnectFactory = ownedReconnectFactory
            appContextRef = appCtx

            val disconnectReason = session.disconnectReason.value
            isAlive = !session.isClosed && disconnectReason == null
            shouldTriggerBackgroundRecovery = !isAlive &&
                !manualDisconnect &&
                !session.isClosed &&
                session.lastDisconnectWasNetworkDrop.value &&
                !isTerminalDisconnectReason(disconnectReason.orEmpty())

            if (isAlive) {
                _state.value = current.copy(promotedToUi = false)
            } else if (shouldTriggerBackgroundRecovery && reconnectFactory != null) {
                priorWatcherToCancel = disconnectWatcherJob
                disconnectWatcherJob = null
            }
        }
        priorWatcherToCancel?.cancel()

        if (!isAlive) {
            return if (shouldTriggerBackgroundRecovery && reconnectFactory != null) {
                // Interactive UI was destroyed mid-drop or exhausted foreground attempts:
                // hand recovery over to background loop.
                startBackgroundReconnectLoop(
                    appCtx = appCtx,
                    generation = gen,
                    hostVeloxId = hostId,
                    hostName = hostName,
                    deadSession = session,
                    initialError = session.disconnectReason.value,
                    reconnectFactory = reconnectFactory,
                )
                CompanionDemoteResult.BACKGROUND_RECOVERY_STARTED
            } else {
                disconnect(appCtx)
                CompanionDemoteResult.TERMINATED
            }
        }

        // Release any foreground media/input sinks and immediately drop PC host to 0% video/audio.
        session.stopMicCapture()
        session.setGamepadRumbleCallback(null)
        session.detachDecoder()
        session.detachAudioPlayer()
        session.initializeContext(appCtx)
        session.setKvmOnlyMode(true)
        session.setRemoteInputMode(FfiAetherRemoteInputMode.REMOTE_MEDIA)
        attachCompanionClipboardSync(appCtx, session)

        VeloxTileBridge.setActiveSession(session.sessionId, hostName, appCtx)
        VeloxPhoneLinkService.startOrUpdate(appCtx)
        return CompanionDemoteResult.DEMOTED_LIVE
    }

    /**
     * Manually terminates the Companion session, cancels all watchers/reconnect loops,
     * unregisters any active [ConnectivityManager.NetworkCallback], closes the native QUIC
     * session on [Dispatchers.IO], updates Tile/Widget, and stops [VeloxPhoneLinkService].
     */
    fun disconnect(context: Context) {
        val appCtx = context.applicationContext ?: context
        val sessionToClose: ActiveClientSession?
        val watcherToCancel: Job?
        val reconnectToCancel: Job?
        val netCbToUnregister: ConnectivityManager.NetworkCallback?
        val priorCtx: Context?
        val hostNameToClear: String
        synchronized(stateLock) {
            currentGeneration++
            manualDisconnect = true
            sessionToClose = ownedSession
            watcherToCancel = disconnectWatcherJob
            reconnectToCancel = reconnectJob
            netCbToUnregister = activeNetworkCallback
            priorCtx = appContextRef
            hostNameToClear = ownedHostName

            ownedSession = null
            ownedHostVeloxId = ""
            ownedHostName = ""
            ownedReconnectFactory = null
            disconnectWatcherJob = null
            reconnectJob = null
            activeNetworkCallback = null
            _state.value = CompanionLinkState.Disconnected
        }

        watcherToCancel?.cancel()
        reconnectToCancel?.cancel()
        unregisterNetworkCallbackSafe(priorCtx ?: appCtx, netCbToUnregister)

        if (sessionToClose != null) {
            VeloxTileBridge.clearActiveSessionIfOwner(
                sessionId = sessionToClose.sessionId,
                hostLabel = hostNameToClear.ifBlank { sessionToClose.hostLabel },
                context = appCtx,
            )
            closeSessionOffMain(sessionToClose)
        } else {
            VeloxTileBridge.clearActiveSession(appCtx)
        }
        VeloxQuickWidgetProvider.refreshAll(appCtx)
        VeloxPhoneLinkService.stop(appCtx)
    }

    private fun configureSessionForCompanionMode(
        appCtx: Context,
        session: ActiveClientSession,
    ) {
        session.initializeContext(appCtx)
        session.stopMicCapture()
        session.setGamepadRumbleCallback(null)
        session.detachDecoder()
        session.detachAudioPlayer()
        session.setKvmOnlyMode(true)
        session.setRemoteInputMode(FfiAetherRemoteInputMode.REMOTE_MEDIA)
        attachCompanionClipboardSync(appCtx, session)
    }

    private fun attachCompanionClipboardSync(
        appCtx: Context,
        session: ActiveClientSession,
    ) {
        val supportsClipboard = try {
            session.welcome.supportsClipboard
        } catch (_: UninitializedPropertyAccessException) {
            false
        }
        if (!supportsClipboard || session.isClosed || session.disconnectReason.value != null) return
        val clip = ClipboardSync(
            context = appCtx,
            onLocalClipboardChanged = { localText ->
                session.sendClipboardSafe(localText)
            },
            onLocalClipboardImageChanged = { width, height, pngBytes ->
                session.sendClipboardImageSafe(width, height, pngBytes)
            },
            localDeviceName = session.localDeviceName(),
        )
        session.attachClipboardSync(clip)
    }

    private fun launchDisconnectWatcher(
        appCtx: Context,
        generation: Long,
        hostVeloxId: String,
        hostName: String,
        session: ActiveClientSession,
        reconnectFactory: (suspend () -> Result<ActiveClientSession>)?,
    ): Job = managerScope.launch {
        val reason = try {
            session.disconnectReason.first { it != null }
        } catch (_: CancellationException) {
            return@launch
        } ?: return@launch

        // If promoted to StreamScreen/RemoteControllerScreen, let the foreground UI own
        // reconnection; wait until either demoted or replaced/disconnected.
        val promotedNow = synchronized(stateLock) {
            if (currentGeneration != generation || manualDisconnect) return@launch
            (_state.value as? CompanionLinkState.Connected)?.promotedToUi == true
        }
        if (promotedNow) {
            try {
                state.first { s ->
                    val genChanged = synchronized(stateLock) {
                        currentGeneration != generation || manualDisconnect
                    }
                    genChanged || s !is CompanionLinkState.Connected || !s.promotedToUi
                }
            } catch (_: CancellationException) {
                return@launch
            }
            val stillSameDeadSession = synchronized(stateLock) {
                currentGeneration == generation &&
                    !manualDisconnect &&
                    ownedSession === session &&
                    (_state.value as? CompanionLinkState.Connected)?.promotedToUi != true
            }
            if (!stillSameDeadSession) return@launch
        }

        val shouldRetry = session.lastDisconnectWasNetworkDrop.value &&
            !isTerminalDisconnectReason(reason)

        if (!shouldRetry || reconnectFactory == null) {
            finalizeTerminalDisconnect(appCtx, generation, session, hostName)
            return@launch
        }

        startBackgroundReconnectLoop(
            appCtx = appCtx,
            generation = generation,
            hostVeloxId = hostVeloxId,
            hostName = hostName,
            deadSession = session,
            initialError = reason,
            reconnectFactory = reconnectFactory,
        )
    }

    private fun startBackgroundReconnectLoop(
        appCtx: Context,
        generation: Long,
        hostVeloxId: String,
        hostName: String,
        deadSession: ActiveClientSession,
        initialError: String?,
        reconnectFactory: suspend () -> Result<ActiveClientSession>,
    ) {
        val job = managerScope.launch {
            lifecycleMutex.withLock {
                val stillValid = synchronized(stateLock) {
                    currentGeneration == generation && !manualDisconnect
                }
                if (!stillValid) return@withLock

                // Free native QUIC resources from the dropped session before reconnecting.
                withContext(NonCancellable + Dispatchers.IO) {
                    deadSession.closeSession()
                }
                synchronized(stateLock) {
                    if (currentGeneration != generation || manualDisconnect) return@withLock
                    if (ownedSession === deadSession) {
                        ownedSession = null
                    }
                    _state.value = CompanionLinkState.Reconnecting(
                        hostVeloxId = hostVeloxId,
                        hostName = hostName,
                        attempt = 1,
                        error = initialError,
                    )
                }
                VeloxPhoneLinkService.refreshNotification(appCtx)

                val networkSignal = Channel<Unit>(Channel.CONFLATED)
                val netCallback = registerNetworkWakeupCallback(appCtx, generation, networkSignal)

                var lastError = initialError
                try {
                    for (index in RECONNECT_BACKOFF_MS.indices) {
                        val attempt = index + 1
                        val stillActive = synchronized(stateLock) {
                            if (currentGeneration != generation || manualDisconnect) {
                                false
                            } else {
                                _state.value = CompanionLinkState.Reconnecting(
                                    hostVeloxId = hostVeloxId,
                                    hostName = hostName,
                                    attempt = attempt,
                                    error = lastError,
                                )
                                true
                            }
                        }
                        if (!stillActive || !isActive) return@withLock
                        VeloxPhoneLinkService.refreshNotification(appCtx)

                        val waitMs = RECONNECT_BACKOFF_MS[index]
                        val wokeByNetwork = withTimeoutOrNull(waitMs) {
                            networkSignal.receive()
                            true
                        } == true
                        if (wokeByNetwork) {
                            // Brief settle delay so Wi-Fi/DHCP routes stabilize before QUIC dial.
                            delay(NETWORK_SETTLE_DELAY_MS)
                        }

                        val canAttempt = synchronized(stateLock) {
                            currentGeneration == generation && !manualDisconnect
                        }
                        if (!canAttempt || !isActive) return@withLock

                        val result = try {
                            reconnectFactory.invoke()
                        } catch (e: CancellationException) {
                            throw e
                        } catch (e: Throwable) {
                            Result.failure(e)
                        }

                        if (result.isSuccess) {
                            val newSession = result.getOrThrow()
                            val adopted = synchronized(stateLock) {
                                if (currentGeneration != generation || manualDisconnect) {
                                    false
                                } else {
                                    ownedSession = newSession
                                    _state.value = CompanionLinkState.Connected(
                                        hostVeloxId = hostVeloxId,
                                        hostName = hostName,
                                        session = newSession,
                                        promotedToUi = false,
                                    )
                                    true
                                }
                            }
                            if (!adopted) {
                                withContext(NonCancellable + Dispatchers.IO) {
                                    newSession.closeSession()
                                }
                                return@withLock
                            }

                            configureSessionForCompanionMode(appCtx, newSession)
                            VeloxTileBridge.setActiveSession(newSession.sessionId, hostName, appCtx)
                            VeloxQuickWidgetProvider.refreshAll(appCtx)
                            VeloxPhoneLinkService.startOrUpdate(appCtx)

                            val nextWatcher = launchDisconnectWatcher(
                                appCtx = appCtx,
                                generation = generation,
                                hostVeloxId = hostVeloxId,
                                hostName = hostName,
                                session = newSession,
                                reconnectFactory = reconnectFactory,
                            )
                            synchronized(stateLock) {
                                if (currentGeneration == generation) {
                                    disconnectWatcherJob = nextWatcher
                                } else {
                                    nextWatcher.cancel()
                                }
                            }
                            return@withLock
                        } else {
                            val err = result.exceptionOrNull()
                            val errMsg = err?.message?.trim().orEmpty()
                            lastError = errMsg.ifBlank { lastError }
                            if (err is TerminalReconnectException || isTerminalDisconnectReason(errMsg)) {
                                break
                            }
                        }
                    }

                    // Exhausted all attempts or hit a terminal error: clean stop.
                    finalizeTerminalDisconnect(appCtx, generation, session = null, hostName = hostName)
                } finally {
                    networkSignal.close()
                    synchronized(stateLock) {
                        if (activeNetworkCallback === netCallback) {
                            activeNetworkCallback = null
                        }
                    }
                    unregisterNetworkCallbackSafe(appCtx, netCallback)
                }
            }
        }

        synchronized(stateLock) {
            if (currentGeneration == generation && !manualDisconnect) {
                reconnectJob?.cancel()
                reconnectJob = job
            } else {
                job.cancel()
            }
        }
    }

    private fun registerNetworkWakeupCallback(
        appCtx: Context,
        generation: Long,
        networkSignal: Channel<Unit>,
    ): ConnectivityManager.NetworkCallback? {
        val cm = appCtx.getSystemService(ConnectivityManager::class.java) ?: return null
        val registeredAtMs = SystemClock.elapsedRealtime()
        val initialNetworkRef = AtomicReference<Network?>(
            try {
                cm.activeNetwork
            } catch (_: SecurityException) {
                null
            } catch (_: RuntimeException) {
                null
            },
        )

        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                val elapsed = SystemClock.elapsedRealtime() - registeredAtMs
                val initial = initialNetworkRef.get()
                if (network != initial || elapsed >= INITIAL_CALLBACK_GRACE_MS) {
                    initialNetworkRef.set(network)
                    networkSignal.trySend(Unit)
                }
            }

            override fun onLost(network: Network) {
                initialNetworkRef.compareAndSet(network, null)
            }
        }

        return try {
            cm.registerDefaultNetworkCallback(callback)
            synchronized(stateLock) {
                if (currentGeneration == generation && !manualDisconnect) {
                    val prev = activeNetworkCallback
                    activeNetworkCallback = callback
                    if (prev != null && prev !== callback) {
                        unregisterNetworkCallbackSafe(appCtx, prev)
                    }
                    callback
                } else {
                    unregisterNetworkCallbackSafe(appCtx, callback)
                    null
                }
            }
        } catch (_: SecurityException) {
            null
        } catch (_: RuntimeException) {
            null
        }
    }

    private fun unregisterNetworkCallbackSafe(
        context: Context?,
        callback: ConnectivityManager.NetworkCallback?,
    ) {
        if (context == null || callback == null) return
        val cm = context.getSystemService(ConnectivityManager::class.java) ?: return
        try {
            cm.unregisterNetworkCallback(callback)
        } catch (_: IllegalArgumentException) {
            // Already unregistered.
        } catch (_: RuntimeException) {
            // Best-effort cleanup.
        }
    }

    private fun finalizeTerminalDisconnect(
        appCtx: Context,
        generation: Long,
        session: ActiveClientSession?,
        hostName: String,
    ) {
        val sessionToClose: ActiveClientSession?
        val netCb: ConnectivityManager.NetworkCallback?
        synchronized(stateLock) {
            if (currentGeneration != generation) return
            sessionToClose = session ?: ownedSession
            netCb = activeNetworkCallback
            ownedSession = null
            ownedHostVeloxId = ""
            ownedHostName = ""
            ownedReconnectFactory = null
            disconnectWatcherJob = null
            reconnectJob = null
            activeNetworkCallback = null
            _state.value = CompanionLinkState.Disconnected
        }

        unregisterNetworkCallbackSafe(appCtx, netCb)

        if (sessionToClose != null) {
            VeloxTileBridge.clearActiveSessionIfOwner(
                sessionId = sessionToClose.sessionId,
                hostLabel = hostName.ifBlank { sessionToClose.hostLabel },
                context = appCtx,
            )
            closeSessionOffMain(sessionToClose)
        } else {
            VeloxTileBridge.clearActiveSession(appCtx)
        }
        VeloxQuickWidgetProvider.refreshAll(appCtx)
        VeloxPhoneLinkService.stop(appCtx)
    }

    private fun closeSessionOffMain(session: ActiveClientSession) {
        session.stopMicCapture()
        session.setGamepadRumbleCallback(null)
        session.detachDecoder()
        session.detachAudioPlayer()
        session.detachClipboardSync()
        managerScope.launch {
            withContext(NonCancellable + Dispatchers.IO) {
                session.closeSession()
            }
        }
    }

    private fun isTerminalDisconnectReason(raw: String): Boolean {
        if (raw.isBlank()) return false
        val lower = raw.lowercase(Locale.ROOT)
        return TERMINAL_REASON_TOKENS.any { token -> lower.contains(token) }
    }

    private val TERMINAL_REASON_TOKENS = arrayOf(
        "host paused",
        "host shutdown",
        "host client limit",
        "no active user session",
        "replaced by new session",
        "kicked",
        "kick",
        "banned",
        "blocked",
        "protocol mismatch",
        "invalid pairing",
        "rejected",
        "access denied",
        "denied",
        "rate limit",
        "too many failed",
        "approval timed out",
        "certificate",
        "fingerprint",
        "disconnesso dall'host",
        "sessione sostituita",
        "espulso",
        "rifiutat",
        "in pausa",
    )
}
