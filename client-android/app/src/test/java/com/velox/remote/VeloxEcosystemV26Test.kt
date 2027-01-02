package com.velox.remote

import android.view.Surface
import com.velox.remote.bridge.CompanionSessionManager
import com.velox.remote.bridge.SavedFriend
import com.velox.remote.bridge.VeloxPrefs
import com.velox.remote.i18n.I18nCommonTable
import com.velox.remote.i18n.I18nConnectTable
import com.velox.remote.i18n.I18nServiceTable
import com.velox.remote.input.GyroGamepadSensor
import com.velox.remote.network.BiometricUnlockChallenge
import com.velox.remote.network.PendingCompanionV3PromptBridge
import com.velox.remote.network.PhoneCompanionV3Bridge
import com.velox.remote.network.WebcamForegroundRequest
import com.velox.remote.network.WebcamPermissionRequest
import java.io.File
import java.nio.file.Files
import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class VeloxEcosystemV26Test {

    private val certA = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    private val certB = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210"
    private val certC = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"

    @Test
    fun savedFriendJsonRoundtripAndLegacyBackwardCompatibility() {
        val favPc = SavedFriend(
            veloxId = "VX-HOME-PC-01",
            name = "Studio \"RTX\" PC",
            certSha256 = certA,
            friendSecret = "secret_alpha_1234",
            access = "unattended",
            os = "windows",
            port = 47984,
            lanIp = "192.168.1.42",
            tailscaleIp = "100.88.10.5",
            userTag = "Cosmin#12345",
            macAddress = "AA:BB:CC:DD:EE:01",
            isFavorite = true,
        )
        val regularPc = SavedFriend(
            veloxId = "VX-LAPTOP-02",
            name = "Work Laptop",
            certSha256 = certB,
            friendSecret = "secret_beta_5678",
            access = "ask_approval",
            os = "windows",
            port = 47984,
            isFavorite = false,
        )

        val json = VeloxPrefs.serializeSavedFriendsJson(listOf(favPc, regularPc))
        assertTrue(json.contains("\"isFavorite\":true"))
        assertTrue(json.contains("\"isFavorite\":false"))

        val parsed = VeloxPrefs.parseSavedFriendsJson(json)
        assertEquals(2, parsed.size)
        assertEquals("VX-HOME-PC-01", parsed[0].veloxId)
        assertEquals("Studio \"RTX\" PC", parsed[0].name)
        assertTrue(parsed[0].isFavorite)
        assertEquals("Cosmin#12345", parsed[0].userTag)
        assertEquals("AA:BB:CC:DD:EE:01", parsed[0].macAddress)
        assertFalse(parsed[1].isFavorite)

        // Legacy v0.25.0 JSON without "isFavorite" field must default to isFavorite = false
        val legacyJson = """
            [
              {
                "veloxId": "VX-LEGACY-99",
                "name": "Legacy Desktop",
                "certSha256": "$certC",
                "friendSecret": "legacy_secret_99",
                "access": "unattended",
                "os": "windows",
                "port": 47984,
                "mac": "12-34-56-78-9a-bc"
              }
            ]
        """.trimIndent()
        val parsedLegacy = VeloxPrefs.parseSavedFriendsJson(legacyJson)
        assertEquals(1, parsedLegacy.size)
        assertFalse(parsedLegacy[0].isFavorite)
        assertEquals("12:34:56:78:9A:BC", parsedLegacy[0].macAddress)
    }

    @Test
    fun upsertPreservesFavoriteStarAcrossReconnectsAndToggleMatchesAllKeys() {
        val initial = SavedFriend(
            veloxId = "VX-MAIN-PC",
            name = "Gaming PC",
            certSha256 = certA,
            friendSecret = "secret_initial_1",
            access = "unattended",
            os = "windows",
            lanIp = "192.168.1.10",
            userTag = "Gamer#54321",
            isFavorite = true,
        )

        // Simulate reconnecting / QR re-scan where caller passes default isFavorite = false
        val reconnectUpdate = SavedFriend(
            veloxId = "VX-MAIN-PC",
            name = "Gaming PC",
            certSha256 = certA,
            friendSecret = "secret_refreshed_2",
            access = "unattended",
            os = "windows",
            lanIp = "192.168.1.77",
            macAddress = "12:23:34:45:56:67",
            isFavorite = false,
        )
        val merged = VeloxPrefs.mergeUpsertSavedFriendList(listOf(initial), reconnectUpdate)
        assertNotNull(merged)
        assertEquals(1, merged!!.size)
        assertTrue("Reconnecting must never reset user's favorite star", merged[0].isFavorite)
        assertEquals("192.168.1.77", merged[0].lanIp)
        assertEquals("Gamer#54321", merged[0].userTag)
        assertEquals("12:23:34:45:56:67", merged[0].macAddress)

        // Toggle off via "friend:<veloxId>" UI key
        val toggledOff = VeloxPrefs.toggleFavoriteInList(merged, "friend:vx-main-pc")
        assertNotNull(toggledOff)
        assertFalse(toggledOff!!.second)
        assertFalse(toggledOff.first[0].isFavorite)

        // Toggle back on via userTag
        val toggledOnByTag = VeloxPrefs.toggleFavoriteInList(toggledOff.first, "Gamer#54321")
        assertNotNull(toggledOnByTag)
        assertTrue(toggledOnByTag!!.second)
        assertTrue(toggledOnByTag.first[0].isFavorite)
    }

    @Test
    fun companionAutoLinkPrioritizesFavoritesFirst() {
        val nonFavLast = SavedFriend(
            veloxId = "VX-OFFICE",
            name = "Office PC",
            certSha256 = certA,
            friendSecret = "secret_office",
            isFavorite = false,
        )
        val favHome = SavedFriend(
            veloxId = "VX-HOME",
            name = "Home Rig",
            certSha256 = certB,
            friendSecret = "secret_home",
            isFavorite = true,
        )
        val favPhone = SavedFriend(
            veloxId = "VX-PHONE",
            name = "Other Phone",
            certSha256 = certC,
            friendSecret = "secret_phone",
            os = "android",
            isFavorite = true,
        )

        val chosen = CompanionSessionManager.resolvePreferredAutoLinkFriend(
            friends = listOf(favPhone, nonFavLast, favHome),
            autoHostId = "VX-OFFICE",
            onlineVeloxIdsLower = setOf("vx-office", "vx-home", "vx-phone"),
        )
        assertNotNull(chosen)
        assertEquals("VX-HOME", chosen!!.veloxId)

        // When favorite is offline, falls back to online autoHostId if non-favorite? Wait: only online candidates are considered!
        val fallbackWhenFavOffline = CompanionSessionManager.resolvePreferredAutoLinkFriend(
            friends = listOf(nonFavLast, favHome),
            autoHostId = "VX-OFFICE",
            onlineVeloxIdsLower = setOf("vx-office"),
        )
        assertNotNull(fallbackWhenFavOffline)
        assertEquals("VX-OFFICE", fallbackWhenFavOffline!!.veloxId)

        assertNull(
            CompanionSessionManager.resolvePreferredAutoLinkFriend(
                friends = listOf(favPhone),
                autoHostId = "VX-PHONE",
                onlineVeloxIdsLower = setOf("vx-phone"),
            ),
        )
    }

    @Test
    fun gyroDeadzoneCurveAndSaturationMath() {
        assertEquals(0.toShort(), GyroGamepadSensor.mapTiltDegToSteerShort(0f))
        assertEquals(0.toShort(), GyroGamepadSensor.mapTiltDegToSteerShort(3.95f))
        assertEquals(0.toShort(), GyroGamepadSensor.mapTiltDegToSteerShort(-4.0f))
        assertEquals(0.toShort(), GyroGamepadSensor.mapTiltDegToSteerShort(Float.NaN))
        assertEquals(0.toShort(), GyroGamepadSensor.mapTiltDegToSteerShort(Float.POSITIVE_INFINITY))

        val midRight = GyroGamepadSensor.mapTiltDegToSteerShort(18f)
        val midLeft = GyroGamepadSensor.mapTiltDegToSteerShort(-18f)
        assertTrue(midRight > 10_000)
        assertEquals(-midRight.toInt(), midLeft.toInt())

        assertEquals(32_767.toShort(), GyroGamepadSensor.mapTiltDegToSteerShort(32f))
        assertEquals(32_767.toShort(), GyroGamepadSensor.mapTiltDegToSteerShort(65f))
        assertEquals((-32_767).toShort(), GyroGamepadSensor.mapTiltDegToSteerShort(-32f))
        assertEquals((-32_767).toShort(), GyroGamepadSensor.mapTiltDegToSteerShort(-80f))
    }

    @Test
    fun camera2UprightRotationCalculation() {
        // Standard back camera (sensor = 90) in portrait (0) -> 90 CW
        assertEquals(
            90,
            PhoneCompanionV3Bridge.computeUprightRotationCw(
                sensorOrientation = 90,
                isFrontFacing = false,
                displayRotation = Surface.ROTATION_0,
            ),
        )
        // Back camera in landscape left-top (ROTATION_90) -> 0 CW
        assertEquals(
            0,
            PhoneCompanionV3Bridge.computeUprightRotationCw(
                sensorOrientation = 90,
                isFrontFacing = false,
                displayRotation = Surface.ROTATION_90,
            ),
        )
        // Standard front camera (sensor = 270) in portrait (0) -> 270 CW; in landscape (ROTATION_90) -> 0 CW
        assertEquals(
            270,
            PhoneCompanionV3Bridge.computeUprightRotationCw(
                sensorOrientation = 270,
                isFrontFacing = true,
                displayRotation = Surface.ROTATION_0,
            ),
        )
        assertEquals(
            0,
            PhoneCompanionV3Bridge.computeUprightRotationCw(
                sensorOrientation = 270,
                isFrontFacing = true,
                displayRotation = Surface.ROTATION_90,
            ),
        )
    }

    @Test
    fun allI18nFormatStringsFormatCleanlyInBothItalianAndEnglish() {
        val tables = listOf(
            "Common" to I18nCommonTable.EN,
            "Connect" to I18nConnectTable.EN,
            "Service" to I18nServiceTable.EN,
        )
        val specifierRegex = Regex("(?<!%)%(?:\\d+\\$)?[-#+0,(]*\\d*(?:\\.\\d+)?([sdfegxocbSDFEGXOCB])")
        for ((tableName, map) in tables) {
            for ((itKey, enVal) in map) {
                if ('%' !in itKey && '%' !in enVal) continue
                val itSpecs = specifierRegex.findAll(itKey).map { it.groupValues[1] }.toList()
                val enSpecs = specifierRegex.findAll(enVal).map { it.groupValues[1] }.toList()
                if (itSpecs.isNotEmpty() || enSpecs.isNotEmpty()) {
                    assertEquals(
                        "Mismatched format specifiers in $tableName for '$itKey' -> '$enVal'",
                        itSpecs,
                        enSpecs,
                    )
                    val sampleArgs: Array<Any> = Array(itSpecs.size) { idx ->
                        when (itSpecs[idx].lowercase(Locale.ROOT)) {
                            "d", "x", "o" -> 42
                            "f", "e", "g" -> 3.5f
                            "c" -> 'V'
                            "b" -> true
                            else -> "Velox"
                        }
                    }
                    val formattedIt = String.format(Locale.ROOT, itKey, *sampleArgs)
                    val formattedEn = String.format(Locale.ROOT, enVal, *sampleArgs)
                    assertTrue(formattedIt.isNotEmpty())
                    assertTrue(formattedEn.isNotEmpty())
                }
            }
        }
    }

    @Test
    fun veloxDriveCommitAdditiveSubfolderMergeAndStagedCleanup() {
        val tempBase = Files.createTempDirectory("velox_drive_merge_test").toFile()
        try {
            val driveRoot = File(tempBase, "VeloxDrive").apply { mkdirs() }
            // Pre-existing local files that MUST remain untouched (additive merge!)
            val localOnlyRoot = File(driveRoot, "keep_local.txt").apply {
                writeText("local-only-root", Charsets.UTF_8)
            }
            val localSubDir = File(driveRoot, "docs/2025").apply { mkdirs() }
            val localNested = File(localSubDir, "archive.md").apply {
                writeText("keep-2025-archive", Charsets.UTF_8)
            }
            val overwrittenFile = File(driveRoot, "docs/2026").apply { mkdirs() }
                .let { File(it, "spec.pdf") }
                .apply { writeText("old-spec-v1", Charsets.UTF_8) }

            // Incoming staged bundle from PC (`<file_receive_dir>/VeloxDriveSync-123/...`)
            val stagedDir = File(tempBase, "VeloxDriveSync-123").apply { mkdirs() }
            File(stagedDir, "docs/2026").apply { mkdirs() }.let {
                File(it, "spec.pdf").writeText("updated-spec-v2", Charsets.UTF_8)
                File(it, "roadmap.txt").writeText("q3-q4-plan", Charsets.UTF_8)
            }
            File(stagedDir, "media/icons").apply { mkdirs() }.let {
                File(it, "badge.svg").writeText("<svg/>", Charsets.UTF_8)
            }

            val committed = PhoneCompanionV3Bridge.commitIncomingVeloxDriveBundle(
                driveRoot = driveRoot,
                stagedDir = stagedDir,
            )

            assertEquals(3, committed)
            assertFalse("Staging directory must be deleted in finally", stagedDir.exists())
            assertEquals("local-only-root", localOnlyRoot.readText(Charsets.UTF_8))
            assertEquals("keep-2025-archive", localNested.readText(Charsets.UTF_8))
            assertEquals("updated-spec-v2", overwrittenFile.readText(Charsets.UTF_8))
            assertEquals(
                "q3-q4-plan",
                File(driveRoot, "docs/2026/roadmap.txt").readText(Charsets.UTF_8),
            )
            assertEquals(
                "<svg/>",
                File(driveRoot, "media/icons/badge.svg").readText(Charsets.UTF_8),
            )
        } finally {
            tempBase.deleteRecursively()
        }
    }

    @Test
    fun veloxDriveRejectsTraversalReservedHiddenAndTempPaths() {
        assertEquals("docs/2026/spec.pdf", PhoneCompanionV3Bridge.validateDriveRelPathSafe("docs\\2026\\spec.pdf"))
        assertEquals("CONSOLE.txt", PhoneCompanionV3Bridge.validateDriveRelPathSafe("CONSOLE.txt"))
        assertEquals("COM10.log", PhoneCompanionV3Bridge.validateDriveRelPathSafe("COM10.log"))

        val invalidPaths = listOf(
            "",
            "/etc/passwd",
            "\\Windows\\System32\\cmd.exe",
            "..",
            "../outside.txt",
            "docs/../../outside.txt",
            "docs/./spec.pdf",
            "docs//spec.pdf",
            "C:/secret.txt",
            "file.txt:Zone.Identifier",
            ".hidden.txt",
            "docs/.velox-resume/chunk.bin",
            "docs/partial.part",
            "docs/upload.tmp",
            "CON.txt",
            "docs/NUL",
            "LPT1.log",
            "trailing_dot./a.txt",
            "trailing_space /a.txt",
        )
        for (bad in invalidPaths) {
            assertNull("Expected '$bad' to be rejected", PhoneCompanionV3Bridge.validateDriveRelPathSafe(bad))
        }

        val tempBase = Files.createTempDirectory("velox_drive_security_test").toFile()
        try {
            val driveRoot = File(tempBase, "VeloxDrive").apply { mkdirs() }
            val stagedDir = File(tempBase, "VeloxDrive").let { File(tempBase, "VeloxDriveSync-sec") }.apply {
                mkdirs()
            }
            // Hidden / temp / reserved files planted in staged directory must be rejected
            File(stagedDir, ".velox-resume").apply { mkdirs() }.let {
                File(it, "evil.bin").writeText("evil", Charsets.UTF_8)
            }
            File(stagedDir, "payload.tmp").writeText("temp", Charsets.UTF_8)
            File(stagedDir, "valid/sub").apply { mkdirs() }.let {
                File(it, "clean.txt").writeText("safe-content", Charsets.UTF_8)
            }

            // Optional OS symlink test (if host OS permits creating symlinks without admin)
            val outsideSecret = File(tempBase, "outside_secret.txt").apply {
                writeText("outside", Charsets.UTF_8)
            }
            runCatching {
                Files.createSymbolicLink(
                    File(stagedDir, "linked_secret.txt").toPath(),
                    outsideSecret.toPath(),
                )
            }

            val committed = PhoneCompanionV3Bridge.commitIncomingVeloxDriveBundle(
                driveRoot = driveRoot,
                stagedDir = stagedDir,
            )
            assertEquals(1, committed)
            assertFalse(stagedDir.exists())
            assertTrue(outsideSecret.exists())
            assertFalse(File(driveRoot, ".velox-resume/evil.bin").exists())
            assertFalse(File(driveRoot, "payload.tmp").exists())
            assertFalse(File(driveRoot, "linked_secret.txt").exists())
            assertEquals("safe-content", File(driveRoot, "valid/sub/clean.txt").readText(Charsets.UTF_8))
        } finally {
            tempBase.deleteRecursively()
        }
    }

    @Test
    fun pendingCompanionPromptNonDestructiveSessionMatchAndBiometricRotationRequeue() {
        PendingCompanionV3PromptBridge.resetForTesting()
        try {
            val nonce = ByteArray(16) { idx -> (idx + 1).toByte() }
            val challenge = BiometricUnlockChallenge(
                sessionId = 77L,
                challengeNonce = nonce,
                challengeHex = "0102030405060708090a0b0c0d0e0f10",
                reason = "Unlock Studio PC",
            )
            PendingCompanionV3PromptBridge.submitBiometricChallenge(challenge)

            // Non-destructive peek + mismatched/transient null session must NOT lose prompt!
            assertEquals(challenge, PendingCompanionV3PromptBridge.peekBiometricChallenge())
            assertNull(PendingCompanionV3PromptBridge.consumeBiometricChallengeForSession(sessionId = 999L))
            assertEquals(
                "Prompt must survive when live session is transiently unavailable or mismatched",
                challenge,
                PendingCompanionV3PromptBridge.peekBiometricChallenge(),
            )

            // Matching live session consumes prompt
            val active = PendingCompanionV3PromptBridge.consumeBiometricChallengeForSession(
                sessionId = 77L,
                expectedHex = challenge.challengeHex,
            )
            assertEquals(challenge, active)
            assertNull(PendingCompanionV3PromptBridge.peekBiometricChallenge())

            // Simulate Activity rotation (`isChangingConfigurations == true`): re-queue before cancel
            PendingCompanionV3PromptBridge.submitBiometricChallenge(active!!)
            assertEquals(challenge, PendingCompanionV3PromptBridge.peekBiometricChallenge())
            val resumedAfterRotation = PendingCompanionV3PromptBridge.consumeBiometricChallengeForSession(
                sessionId = 77L,
            )
            assertEquals(challenge, resumedAfterRotation)
            assertNull(PendingCompanionV3PromptBridge.peekBiometricChallenge())

            // Verify WebcamPermissionRequest & WebcamForegroundRequest non-destructive session guards
            val permReq = WebcamPermissionRequest(sessionId = 77L, frontCamera = true, maxDim = 1280, fps = 20)
            val fgReq = WebcamForegroundRequest(sessionId = 77L, frontCamera = false, maxDim = 1280, fps = 24)
            PendingCompanionV3PromptBridge.submitWebcamPermissionRequest(permReq)
            PendingCompanionV3PromptBridge.submitWebcamForegroundRequest(fgReq)

            assertNull(PendingCompanionV3PromptBridge.consumeWebcamPermissionRequestForSession(42L))
            assertNull(PendingCompanionV3PromptBridge.consumeWebcamForegroundRequestForSession(42L))
            assertEquals(permReq, PendingCompanionV3PromptBridge.peekWebcamPermissionRequest())
            assertEquals(fgReq, PendingCompanionV3PromptBridge.peekWebcamForegroundRequest())

            assertEquals(permReq, PendingCompanionV3PromptBridge.consumeWebcamPermissionRequestForSession(77L))
            assertEquals(fgReq, PendingCompanionV3PromptBridge.consumeWebcamForegroundRequestForSession(77L))
            assertNull(PendingCompanionV3PromptBridge.peekWebcamPermissionRequest())
            assertNull(PendingCompanionV3PromptBridge.peekWebcamForegroundRequest())
        } finally {
            PendingCompanionV3PromptBridge.resetForTesting()
        }
    }

    @Test
    fun webcamJpegAdaptiveQualityLadderStepsDownAndDropsOversizedFrame() {
        val cap = PhoneCompanionV3Bridge.MAX_WEBCAM_JPEG_BYTES
        assertEquals(384 * 1024, cap)

        // 1. Fits at quality 72 on first pass
        val tried1 = mutableListOf<Int>()
        val res1 = PhoneCompanionV3Bridge.compressWithQualityLadder(cap) { q ->
            tried1.add(q)
            ByteArray(120 * 1024)
        }
        assertEquals(listOf(72), tried1)
        assertNotNull(res1)
        assertEquals(120 * 1024, res1!!.size)

        // 2. Oversized at 72 & 50, fits at 35
        val tried2 = mutableListOf<Int>()
        val res2 = PhoneCompanionV3Bridge.compressWithQualityLadder(cap) { q ->
            tried2.add(q)
            when (q) {
                72 -> ByteArray(cap + 50_000)
                50 -> ByteArray(cap + 1)
                else -> ByteArray(cap)
            }
        }
        assertEquals(listOf(72, 50, 35), tried2)
        assertNotNull(res2)
        assertEquals(cap, res2!!.size)

        // 3. Still > 384 KiB even at quality 35 -> dropped cleanly (returns null)
        val tried3 = mutableListOf<Int>()
        val res3 = PhoneCompanionV3Bridge.compressWithQualityLadder(cap) { q ->
            tried3.add(q)
            ByteArray(cap + 10)
        }
        assertEquals(listOf(72, 50, 35), tried3)
        assertNull(res3)
    }
}
