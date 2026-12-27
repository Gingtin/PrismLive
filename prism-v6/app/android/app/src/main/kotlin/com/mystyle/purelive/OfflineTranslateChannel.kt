package com.mystyle.purelive

import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import com.google.mlkit.common.model.DownloadConditions
import com.google.mlkit.common.model.RemoteModelManager
import com.google.mlkit.nl.translate.TranslateLanguage
import com.google.mlkit.nl.translate.TranslateRemoteModel
import com.google.mlkit.nl.translate.Translation
import com.google.mlkit.nl.translate.Translator
import com.google.mlkit.nl.translate.TranslatorOptions
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import java.util.concurrent.ConcurrentHashMap

/**
 * On-device offline neural translation backed by Google ML Kit (`com.mystyle.prism/translate`).
 *
 * - Zero bundled language weights (~30 MB per language downloaded on demand).
 * - In-memory installed model cache eliminates per-line Play Services IPC overhead.
 * - Reusable `Translator` instances keyed by `from->to` warmed up on room entry.
 */
internal class OfflineTranslateChannel {
    private val mainHandler = Handler(Looper.getMainLooper())
    private val modelManager by lazy { RemoteModelManager.getInstance() }
    private val translators = ConcurrentHashMap<String, Translator>()
    private val installedCache = ConcurrentHashMap.newKeySet<String>()
    @Volatile
    private var cacheInitialized = false

    fun handle(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            "isSupported" -> result.success(true)
            "listInstalled" -> listInstalled(result)
            "downloadModel" -> {
                val lang = call.argument<String>("lang").orEmpty()
                val requireWifi = call.argument<Boolean>("requireWifi") ?: false
                downloadModel(lang, requireWifi, result)
            }
            "deleteModel" -> {
                val lang = call.argument<String>("lang").orEmpty()
                deleteModel(lang, result)
            }
            "warmUp" -> {
                val from = call.argument<String>("from") ?: "en"
                val to = call.argument<String>("to") ?: "zh"
                warmUp(from, to, result)
            }
            "translate" -> {
                val text = call.argument<String>("text").orEmpty()
                val from = call.argument<String>("from") ?: "en"
                val to = call.argument<String>("to") ?: "zh"
                val autoDownload = call.argument<Boolean>("autoDownload") ?: false
                translate(text, from, to, autoDownload, result)
            }
            else -> result.notImplemented()
        }
    }

    private fun normalizeLang(raw: String): String? {
        val code = raw.trim().lowercase().substringBefore('-').substringBefore('_')
        return when (code) {
            "zh", "cn", "chs", "cht" -> TranslateLanguage.CHINESE
            "en" -> TranslateLanguage.ENGLISH
            "ja", "jp" -> TranslateLanguage.JAPANESE
            "ko", "kr" -> TranslateLanguage.KOREAN
            "es" -> TranslateLanguage.SPANISH
            "fr" -> TranslateLanguage.FRENCH
            "de" -> TranslateLanguage.GERMAN
            "ru" -> TranslateLanguage.RUSSIAN
            "th" -> TranslateLanguage.THAI
            "vi" -> TranslateLanguage.VIETNAMESE
            "id" -> TranslateLanguage.INDONESIAN
            "pt" -> TranslateLanguage.PORTUGUESE
            "it" -> TranslateLanguage.ITALIAN
            "tr" -> TranslateLanguage.TURKISH
            else -> TranslateLanguage.fromLanguageTag(code)
        }
    }

    private fun refreshInstalledCache(onDone: (List<String>) -> Unit, onError: (Exception) -> Unit) {
        modelManager
            .getDownloadedModels(TranslateRemoteModel::class.java)
            .addOnSuccessListener { models ->
                val list = models.map { it.language }.sorted()
                installedCache.clear()
                installedCache.addAll(list)
                cacheInitialized = true
                onDone(list)
            }
            .addOnFailureListener { e -> onError(e) }
    }

    private fun listInstalled(result: MethodChannel.Result) {
        refreshInstalledCache(
            onDone = { list -> mainHandler.post { result.success(list) } },
            onError = { e ->
                mainHandler.post {
                    result.error("LIST_FAILED", e.message ?: "failed to list models", null)
                }
            },
        )
    }

    private fun downloadModel(rawLang: String, requireWifi: Boolean, result: MethodChannel.Result) {
        val lang = normalizeLang(rawLang)
        if (lang == null) {
            result.error("INVALID_LANG", "unsupported language code: $rawLang", null)
            return
        }
        val model = TranslateRemoteModel.Builder(lang).build()
        val condBuilder = DownloadConditions.Builder()
        if (requireWifi) {
            condBuilder.requireWifi()
        }
        modelManager
            .download(model, condBuilder.build())
            .addOnSuccessListener {
                installedCache.add(lang)
                cacheInitialized = true
                mainHandler.post { result.success(true) }
            }
            .addOnFailureListener { e ->
                mainHandler.post {
                    result.error("DOWNLOAD_FAILED", e.message ?: "model download failed", null)
                }
            }
    }

    private fun deleteModel(rawLang: String, result: MethodChannel.Result) {
        val lang = normalizeLang(rawLang)
        if (lang == null) {
            result.error("INVALID_LANG", "unsupported language code: $rawLang", null)
            return
        }
        val keysToRemove = translators.keys.filter { key ->
            val parts = key.split("->")
            parts.size == 2 && (parts[0] == lang || parts[1] == lang)
        }
        for (k in keysToRemove) {
            translators.remove(k)?.close()
        }
        val model = TranslateRemoteModel.Builder(lang).build()
        modelManager
            .deleteDownloadedModel(model)
            .addOnSuccessListener {
                installedCache.remove(lang)
                mainHandler.post { result.success(true) }
            }
            .addOnFailureListener { e ->
                mainHandler.post {
                    result.error("DELETE_FAILED", e.message ?: "model delete failed", null)
                }
            }
    }

    private fun getOrCreateTranslator(from: String, to: String): Translator {
        val key = "$from->$to"
        return translators.computeIfAbsent(key) {
            val opts = TranslatorOptions.Builder()
                .setSourceLanguage(from)
                .setTargetLanguage(to)
                .build()
            Translation.getClient(opts)
        }
    }

    private fun warmUp(rawFrom: String, rawTo: String, result: MethodChannel.Result) {
        val from = normalizeLang(rawFrom)
        val to = normalizeLang(rawTo)
        if (from == null || to == null || from == to) {
            result.success(false)
            return
        }
        val proceed = {
            if (!installedCache.contains(from) || !installedCache.contains(to)) {
                mainHandler.post { result.success(false) }
            } else {
                val tr = getOrCreateTranslator(from, to)
                tr.translate("ok")
                    .addOnSuccessListener { mainHandler.post { result.success(true) } }
                    .addOnFailureListener { mainHandler.post { result.success(false) } }
            }
        }
        if (cacheInitialized) {
            proceed()
        } else {
            refreshInstalledCache(
                onDone = { _ -> proceed() },
                onError = { _ -> mainHandler.post { result.success(false) } },
            )
        }
    }

    private fun translate(
        text: String,
        rawFrom: String,
        rawTo: String,
        autoDownload: Boolean,
        result: MethodChannel.Result,
    ) {
        val trimmed = text.trim()
        if (trimmed.isEmpty()) {
            result.success(mapOf("translated" to "", "latencyMs" to 0, "engine" to "mlkit"))
            return
        }
        val from = normalizeLang(rawFrom)
        val to = normalizeLang(rawTo)
        if (from == null || to == null) {
            result.error("INVALID_LANG", "unsupported pair: $rawFrom -> $rawTo", null)
            return
        }
        if (from == to) {
            result.success(mapOf("translated" to trimmed, "latencyMs" to 0, "engine" to "mlkit"))
            return
        }

        val startMs = SystemClock.elapsedRealtime()
        val runTranslate = {
            val tr = getOrCreateTranslator(from, to)
            val run = {
                tr.translate(trimmed)
                    .addOnSuccessListener { out ->
                        val elapsed = (SystemClock.elapsedRealtime() - startMs).coerceAtLeast(0L)
                        mainHandler.post {
                            result.success(
                                mapOf(
                                    "translated" to out,
                                    "latencyMs" to elapsed,
                                    "engine" to "mlkit",
                                ),
                            )
                        }
                    }
                    .addOnFailureListener { e ->
                        mainHandler.post {
                            result.error("TRANSLATE_FAILED", e.message ?: "translate error", null)
                        }
                    }
            }
            if (autoDownload) {
                tr.downloadModelIfNeeded(DownloadConditions.Builder().build())
                    .addOnSuccessListener {
                        installedCache.add(from)
                        installedCache.add(to)
                        run()
                    }
                    .addOnFailureListener { e ->
                        mainHandler.post {
                            result.error("MODEL_MISSING", e.message ?: "model download failed", null)
                        }
                    }
            } else if (!installedCache.contains(from) || !installedCache.contains(to)) {
                mainHandler.post {
                    result.error("MODEL_MISSING", "language pack not installed: $from/$to", null)
                }
            } else {
                run()
            }
        }

        if (cacheInitialized) {
            runTranslate()
        } else {
            refreshInstalledCache(
                onDone = { _ -> runTranslate() },
                onError = { e ->
                    mainHandler.post {
                        result.error("MODEL_QUERY_FAILED", e.message ?: "cache init failed", null)
                    }
                },
            )
        }
    }

    fun dispose() {
        for (tr in translators.values) {
            try {
                tr.close()
            } catch (_: Throwable) {
            }
        }
        translators.clear()
    }
}
