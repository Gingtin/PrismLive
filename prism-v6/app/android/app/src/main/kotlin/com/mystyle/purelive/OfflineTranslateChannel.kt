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
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

/**
 * On-device offline neural translation backed by Google ML Kit (`com.mystyle.prism/translate`).
 *
 * - Zero bundled language weights (~30 MB per language downloaded on demand).
 * - Atomic immutable `installedCache` with single-flight initialization prevents race clears.
 * - Reference-counted `ManagedTranslator` defers `close()` until in-flight inferences finish.
 */
internal class OfflineTranslateChannel {
    private class ManagedTranslator(val client: Translator) {
        private val activeCalls = AtomicInteger(0)
        private val closeRequested = AtomicBoolean(false)
        private val closed = AtomicBoolean(false)

        /** Acquires a call lease; returns `false` if this translator is already retiring. */
        fun acquire(): Boolean {
            while (true) {
                if (closeRequested.get()) return false
                val cur = activeCalls.get()
                if (activeCalls.compareAndSet(cur, cur + 1)) {
                    if (closeRequested.get()) {
                        release()
                        return false
                    }
                    return true
                }
            }
        }

        fun release() {
            val remaining = activeCalls.decrementAndGet()
            if (remaining == 0 && closeRequested.get()) {
                closeClientOnce()
            }
        }

        fun requestClose() {
            closeRequested.set(true)
            if (activeCalls.get() == 0) {
                closeClientOnce()
            }
        }

        private fun closeClientOnce() {
            if (closed.compareAndSet(false, true)) {
                try {
                    client.close()
                } catch (_: Throwable) {
                }
            }
        }
    }

    private val mainHandler = Handler(Looper.getMainLooper())
    private val modelManager by lazy { RemoteModelManager.getInstance() }
    private val translators = ConcurrentHashMap<String, ManagedTranslator>()

    private val refreshLock = Any()
    @Volatile
    private var installedCache: Set<String> = emptySet()
    @Volatile
    private var cacheInitialized = false
    private var refreshInFlight = false
    private val pendingRefreshCallbacks =
        mutableListOf<Pair<(Set<String>) -> Unit, (Exception) -> Unit>>()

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

    private fun refreshInstalledCacheSingleFlight(
        forceRefresh: Boolean,
        onDone: (Set<String>) -> Unit,
        onError: (Exception) -> Unit,
    ) {
        val shouldStart: Boolean
        synchronized(refreshLock) {
            if (!forceRefresh && cacheInitialized) {
                onDone(installedCache)
                return
            }
            pendingRefreshCallbacks.add(onDone to onError)
            if (refreshInFlight) {
                shouldStart = false
            } else {
                refreshInFlight = true
                shouldStart = true
            }
        }
        if (!shouldStart) return

        modelManager
            .getDownloadedModels(TranslateRemoteModel::class.java)
            .addOnSuccessListener { models ->
                val snapshot = models.map { it.language }.toSet()
                val callbacks: List<Pair<(Set<String>) -> Unit, (Exception) -> Unit>>
                synchronized(refreshLock) {
                    installedCache = snapshot
                    cacheInitialized = true
                    refreshInFlight = false
                    callbacks = pendingRefreshCallbacks.toList()
                    pendingRefreshCallbacks.clear()
                }
                for ((doneCb, _) in callbacks) {
                    doneCb(snapshot)
                }
            }
            .addOnFailureListener { e ->
                val callbacks: List<Pair<(Set<String>) -> Unit, (Exception) -> Unit>>
                synchronized(refreshLock) {
                    refreshInFlight = false
                    callbacks = pendingRefreshCallbacks.toList()
                    pendingRefreshCallbacks.clear()
                }
                for ((_, errCb) in callbacks) {
                    errCb(e)
                }
            }
    }

    private fun listInstalled(result: MethodChannel.Result) {
        refreshInstalledCacheSingleFlight(
            forceRefresh = true,
            onDone = { snapshot ->
                val sorted = snapshot.sorted()
                mainHandler.post { result.success(sorted) }
            },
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
                synchronized(refreshLock) {
                    installedCache = installedCache + lang
                    cacheInitialized = true
                }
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
            translators.remove(k)?.requestClose()
        }
        val model = TranslateRemoteModel.Builder(lang).build()
        modelManager
            .deleteDownloadedModel(model)
            .addOnSuccessListener {
                synchronized(refreshLock) {
                    installedCache = installedCache - lang
                }
                mainHandler.post { result.success(true) }
            }
            .addOnFailureListener { e ->
                mainHandler.post {
                    result.error("DELETE_FAILED", e.message ?: "model delete failed", null)
                }
            }
    }

    private fun acquireTranslator(from: String, to: String): ManagedTranslator {
        val key = "$from->$to"
        while (true) {
            val candidate = translators.computeIfAbsent(key) {
                val opts = TranslatorOptions.Builder()
                    .setSourceLanguage(from)
                    .setTargetLanguage(to)
                    .build()
                ManagedTranslator(Translation.getClient(opts))
            }
            if (candidate.acquire()) {
                return candidate
            }
            translators.remove(key, candidate)
        }
    }

    private fun warmUp(rawFrom: String, rawTo: String, result: MethodChannel.Result) {
        val from = normalizeLang(rawFrom)
        val to = normalizeLang(rawTo)
        if (from == null || to == null || from == to) {
            result.success(false)
            return
        }
        refreshInstalledCacheSingleFlight(
            forceRefresh = false,
            onDone = { snapshot ->
                if (!snapshot.contains(from) || !snapshot.contains(to)) {
                    mainHandler.post { result.success(false) }
                } else {
                    val tr = acquireTranslator(from, to)
                    tr.client.translate("ok")
                        .addOnSuccessListener {
                            tr.release()
                            mainHandler.post { result.success(true) }
                        }
                        .addOnFailureListener {
                            tr.release()
                            mainHandler.post { result.success(false) }
                        }
                }
            },
            onError = { _ -> mainHandler.post { result.success(false) } },
        )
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
        refreshInstalledCacheSingleFlight(
            forceRefresh = false,
            onDone = { snapshot ->
                if (!autoDownload && (!snapshot.contains(from) || !snapshot.contains(to))) {
                    mainHandler.post {
                        result.error("MODEL_MISSING", "language pack not installed: $from/$to", null)
                    }
                    return@refreshInstalledCacheSingleFlight
                }
                val tr = acquireTranslator(from, to)
                val runInference = {
                    tr.client.translate(trimmed)
                        .addOnSuccessListener { out ->
                            val elapsed = (SystemClock.elapsedRealtime() - startMs).coerceAtLeast(0L)
                            tr.release()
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
                            tr.release()
                            mainHandler.post {
                                result.error("TRANSLATE_FAILED", e.message ?: "translate error", null)
                            }
                        }
                }
                if (autoDownload) {
                    tr.client.downloadModelIfNeeded(DownloadConditions.Builder().build())
                        .addOnSuccessListener {
                            synchronized(refreshLock) {
                                installedCache = installedCache + from + to
                                cacheInitialized = true
                            }
                            runInference()
                        }
                        .addOnFailureListener { e ->
                            tr.release()
                            mainHandler.post {
                                result.error("MODEL_MISSING", e.message ?: "model download failed", null)
                            }
                        }
                } else {
                    runInference()
                }
            },
            onError = { e ->
                mainHandler.post {
                    result.error("MODEL_QUERY_FAILED", e.message ?: "cache init failed", null)
                }
            },
        )
    }

    fun dispose() {
        for (tr in translators.values) {
            tr.requestClose()
        }
        translators.clear()
    }
}
