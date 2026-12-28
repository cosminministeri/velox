package com.velox.remote.i18n

import android.content.Context
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.util.Locale

/**
 * Zero-dependency UI language support (Italian / English).
 *
 * UI code keeps the Italian literal as the key and wraps it with [tr] / [trf]. Reading
 * [I18n.language] inside a composable subscribes it to recomposition, so switching language
 * refreshes the whole UI instantly. Missing translations fall back to the Italian original.
 */
object I18n {
    enum class Lang(val code: String, val nativeName: String) {
        IT("it", "Italiano"),
        EN("en", "English");

        companion object {
            fun fromCode(raw: String?): Lang? = when (raw?.trim()?.lowercase(Locale.ROOT)?.take(2)) {
                "it" -> IT
                "en" -> EN
                else -> null
            }
        }
    }

    private const val PREFS_NAME = "velox_i18n"
    private const val KEY_LANGUAGE = "ui_language"

    var language by mutableStateOf(Lang.IT)
        private set

    /** Loads the persisted language (or the device language as a suggestion when unset). */
    fun init(context: Context) {
        language = storedLanguage(context) ?: suggestedLanguage()
    }

    /** `true` once the user explicitly picked a language (first-launch picker shown otherwise). */
    fun isChosen(context: Context): Boolean = storedLanguage(context) != null

    fun setLanguage(context: Context, lang: Lang) {
        context.applicationContext
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putString(KEY_LANGUAGE, lang.code)
            .apply()
        language = lang
    }

    fun suggestedLanguage(): Lang =
        if (Locale.getDefault().language.equals("it", ignoreCase = true)) Lang.IT else Lang.EN

    val isEnglish: Boolean get() = language == Lang.EN

    private fun storedLanguage(context: Context): Lang? = Lang.fromCode(
        context.applicationContext
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .getString(KEY_LANGUAGE, null)
    )

    internal fun lookup(italian: String): String? =
        I18nConnectTable.EN[italian] ?: I18nCommonTable.EN[italian] ?: I18nServiceTable.EN[italian]
}

/** Translates an Italian UI literal to the active language. */
fun tr(italian: String): String =
    if (I18n.language == I18n.Lang.EN) I18n.lookup(italian) ?: italian else italian

/** Translates an Italian `String.format` template (e.g. `"Connesso a %s"`) and formats it. */
fun trf(italianTemplate: String, vararg args: Any?): String =
    String.format(Locale.ROOT, tr(italianTemplate), *args)
