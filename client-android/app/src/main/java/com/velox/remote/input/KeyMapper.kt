package com.velox.remote.input

import com.velox.remote.ffi.VeloxClientHandleInterface

/**
 * Hardware Win32 Set-1 keyboard scan code descriptor.
 */
data class PcKey(
    val scanCode: UShort,
    val extended: Boolean = false,
)

/**
 * Exact Win32 Set-1 hardware scan codes and safe send helpers for PC remote control.
 */
object KeyMapper {
    val ESC = PcKey(0x01u, extended = false)
    val TAB = PcKey(0x0Fu, extended = false)
    val LCTRL = PcKey(0x1Du, extended = false)
    val LSHIFT = PcKey(0x2Au, extended = false)
    val LALT = PcKey(0x38u, extended = false)
    val LWIN = PcKey(0x5Bu, extended = true)
    val ENTER = PcKey(0x1Cu, extended = false)
    val BACKSPACE = PcKey(0x0Eu, extended = false)
    val DELETE = PcKey(0x53u, extended = true)
    val UP = PcKey(0x48u, extended = true)
    val DOWN = PcKey(0x50u, extended = true)
    val LEFT = PcKey(0x4Bu, extended = true)
    val RIGHT = PcKey(0x4Du, extended = true)
    val C = PcKey(0x2Eu, extended = false)
    val V = PcKey(0x2Fu, extended = false)
    val X = PcKey(0x2Du, extended = false)
    val Z = PcKey(0x2Cu, extended = false)
    val A = PcKey(0x1Eu, extended = false)
    val D = PcKey(0x20u, extended = false)
    val F = PcKey(0x21u, extended = false)
    val S = PcKey(0x1Fu, extended = false)
    val T = PcKey(0x14u, extended = false)
    val W = PcKey(0x11u, extended = false)
    val F5 = PcKey(0x3Fu, extended = false)
    val SPACE = PcKey(0x39u, extended = false)
    val HOME = PcKey(0x47u, extended = true)
    val END = PcKey(0x4Fu, extended = true)
    val PGUP = PcKey(0x49u, extended = true)
    val PGDN = PcKey(0x51u, extended = true)

    fun sendTap(
        session: VeloxClientHandleInterface,
        scanCode: UShort,
        extended: Boolean = false,
    ) {
        try {
            session.sendKey(scanCode, extended, true)
            session.sendKey(scanCode, extended, false)
        } catch (_: IllegalStateException) {
            // Session handle was closed concurrently.
        }
    }

    fun sendTap(
        session: VeloxClientHandleInterface,
        key: PcKey,
    ) {
        sendTap(session, key.scanCode, key.extended)
    }

    fun sendKeyState(
        session: VeloxClientHandleInterface,
        key: PcKey,
        pressed: Boolean,
    ) {
        try {
            session.sendKey(key.scanCode, key.extended, pressed)
        } catch (_: IllegalStateException) {
            // Session handle was closed concurrently.
        }
    }

    fun sendCombo(
        session: VeloxClientHandleInterface,
        modifierScanCode: UShort,
        modifierExt: Boolean,
        keyScanCode: UShort,
        keyExt: Boolean,
    ) {
        try {
            session.sendKey(modifierScanCode, modifierExt, true)
            session.sendKey(keyScanCode, keyExt, true)
            session.sendKey(keyScanCode, keyExt, false)
            session.sendKey(modifierScanCode, modifierExt, false)
        } catch (_: IllegalStateException) {
            // Session handle was closed concurrently.
        }
    }

    fun sendCombo(
        session: VeloxClientHandleInterface,
        modifier: PcKey,
        key: PcKey,
    ) {
        sendCombo(
            session = session,
            modifierScanCode = modifier.scanCode,
            modifierExt = modifier.extended,
            keyScanCode = key.scanCode,
            keyExt = key.extended,
        )
    }

    fun sendCombo3(
        session: VeloxClientHandleInterface,
        modifier1: PcKey,
        modifier2: PcKey,
        key: PcKey,
    ) {
        try {
            session.sendKey(modifier1.scanCode, modifier1.extended, true)
            session.sendKey(modifier2.scanCode, modifier2.extended, true)
            session.sendKey(key.scanCode, key.extended, true)
            session.sendKey(key.scanCode, key.extended, false)
            session.sendKey(modifier2.scanCode, modifier2.extended, false)
            session.sendKey(modifier1.scanCode, modifier1.extended, false)
        } catch (_: IllegalStateException) {
            // Session handle was closed concurrently.
        }
    }

    /**
     * Maps US-QWERTY ASCII letters/digits to Set-1 scan codes so sticky Ctrl/Alt modifiers
     * work cleanly when typing from the Android soft keyboard (e.g., Ctrl+S, Ctrl+F).
     */
    fun asciiToPcKey(ch: Char): PcKey? = when (ch.lowercaseChar()) {
        'a' -> A
        'b' -> PcKey(0x30u)
        'c' -> C
        'd' -> PcKey(0x20u)
        'e' -> PcKey(0x12u)
        'f' -> PcKey(0x21u)
        'g' -> PcKey(0x22u)
        'h' -> PcKey(0x23u)
        'i' -> PcKey(0x17u)
        'j' -> PcKey(0x24u)
        'k' -> PcKey(0x25u)
        'l' -> PcKey(0x26u)
        'm' -> PcKey(0x32u)
        'n' -> PcKey(0x31u)
        'o' -> PcKey(0x18u)
        'p' -> PcKey(0x19u)
        'q' -> PcKey(0x10u)
        'r' -> PcKey(0x13u)
        's' -> PcKey(0x1Fu)
        't' -> PcKey(0x14u)
        'u' -> PcKey(0x16u)
        'v' -> V
        'w' -> PcKey(0x11u)
        'x' -> X
        'y' -> PcKey(0x15u)
        'z' -> Z
        '1' -> PcKey(0x02u)
        '2' -> PcKey(0x03u)
        '3' -> PcKey(0x04u)
        '4' -> PcKey(0x05u)
        '5' -> PcKey(0x06u)
        '6' -> PcKey(0x07u)
        '7' -> PcKey(0x08u)
        '8' -> PcKey(0x09u)
        '9' -> PcKey(0x0Au)
        '0' -> PcKey(0x0Bu)
        '-' -> PcKey(0x0Cu)
        '=' -> PcKey(0x0Du)
        '[' -> PcKey(0x1Au)
        ']' -> PcKey(0x1Bu)
        ';' -> PcKey(0x27u)
        '\'' -> PcKey(0x28u)
        '`' -> PcKey(0x29u)
        '\\' -> PcKey(0x2Bu)
        ',' -> PcKey(0x33u)
        '.' -> PcKey(0x34u)
        '/' -> PcKey(0x35u)
        ' ' -> SPACE
        '\t' -> TAB
        '\n', '\r' -> ENTER
        else -> null
    }
}
