package com.mystyle.purelive

import android.Manifest
import android.app.Activity
import android.app.Dialog
import android.app.KeyguardManager
import android.app.PictureInPictureParams
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Color
import android.hardware.biometrics.BiometricManager
import android.hardware.biometrics.BiometricPrompt
import android.net.Uri
import android.os.Build
import android.os.CancellationSignal
import android.os.Handler
import android.os.Looper
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import android.util.Rational
import android.view.ViewGroup
import android.view.WindowManager
import android.webkit.CookieManager
import android.webkit.WebResourceRequest
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel
import java.security.KeyStore
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

class MainActivity : FlutterActivity() {
    companion object {
        private const val CHANNEL = "com.mystyle.prism/platform"
        private const val KEYSTORE_ALIAS = "prism_v6_vault_wrapping_key"
        private const val PREFS_NAME = "prism_v6_keystore_prefs"
        private const val PREF_KEY_CT = "vault_master_ct"
        private const val PREF_KEY_IV = "vault_master_iv"
        private const val REQ_CONFIRM_CREDENTIAL = 6101
        private const val REQ_POST_NOTIFICATIONS = 6102
    }

    private var platformChannel: MethodChannel? = null
    private val offlineTranslateChannel = OfflineTranslateChannel()
    private var pendingAuthResult: MethodChannel.Result? = null
    private var notifPermissionRequested = false

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "com.mystyle.prism/translate")
            .setMethodCallHandler { call, result ->
                offlineTranslateChannel.handle(call, result)
            }
        val channel = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, CHANNEL)
        platformChannel = channel
        MediaPlaybackService.actionListener = { action ->
            runOnUiThread {
                platformChannel?.invokeMethod("onMediaAction", action)
            }
        }
        channel
            .setMethodCallHandler { call, result ->
                when (call.method) {
                    "getAppFilesDir" -> {
                        result.success(filesDir.absolutePath)
                    }

                    "getOrCreateVaultMasterKeyHex" -> {
                        try {
                            result.success(getOrCreateVaultMasterKeyHex())
                        } catch (e: VaultKeyDecryptException) {
                            result.error(
                                "KEYSTORE_DECRYPT_FAILED",
                                e.message ?: "existing vault key decrypt failed",
                                null,
                            )
                        } catch (t: Throwable) {
                            result.error("KEYSTORE_ERROR", t.message ?: "keystore failure", null)
                        }
                    }

                    "resetVaultMasterKeyHex" -> {
                        try {
                            result.success(forceResetVaultMasterKeyHex())
                        } catch (t: Throwable) {
                            result.error("KEYSTORE_ERROR", t.message ?: "keystore reset failure", null)
                        }
                    }

                    "openWebViewLogin" -> {
                        val loginUrl = call.argument<String>("loginUrl")?.trim() ?: ""
                        val cookieDomains = call.argument<List<String>>("cookieDomains") ?: emptyList()
                        val requiredCookies =
                            call.argument<List<String>>("requiredCookieNames") ?: emptyList()
                        val successHints =
                            call.argument<List<String>>("successUrlHints") ?: emptyList()
                        val userAgent = call.argument<String>("userAgent") ?: ""
                        if (!loginUrl.startsWith("https://")) {
                            result.error("INVALID_URL", "loginUrl must use HTTPS", null)
                            return@setMethodCallHandler
                        }
                        showWebViewLoginDialog(
                            loginUrl = loginUrl,
                            cookieDomains = cookieDomains,
                            requiredCookies = requiredCookies,
                            successHints = successHints,
                            userAgent = userAgent,
                            result = result,
                        )
                    }

                    "setScreenBrightness" -> {
                        val raw = call.argument<Double>("value") ?: -1.0
                        runOnUiThread {
                            val lp = window.attributes
                            lp.screenBrightness = if (raw < 0.0) {
                                WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_NONE
                            } else {
                                raw.toFloat().coerceIn(0.05f, 1.0f)
                            }
                            window.attributes = lp
                        }
                        result.success(null)
                    }

                    "setKeepScreenOn" -> {
                        val enabled = call.argument<Boolean>("enabled") ?: false
                        runOnUiThread {
                            if (enabled) {
                                window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                            } else {
                                window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                            }
                        }
                        result.success(null)
                    }

                    "enterPipMode" -> {
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                            try {
                                val rawW = (call.argument<Int>("width") ?: 16).coerceAtLeast(1)
                                val rawH = (call.argument<Int>("height") ?: 9).coerceAtLeast(1)
                                // Android requires aspect ratio between 1:2.39 and 2.39:1
                                val rawRatio = rawW.toFloat() / rawH.toFloat()
                                val ratio = when {
                                    rawRatio > 2.39f -> Rational(239, 100)
                                    rawRatio < 1f / 2.39f -> Rational(100, 239)
                                    else -> Rational(rawW, rawH)
                                }
                                val params = PictureInPictureParams.Builder()
                                    .setAspectRatio(ratio)
                                    .build()
                                result.success(enterPictureInPictureMode(params))
                            } catch (t: Throwable) {
                                result.success(false)
                            }
                        } else {
                            result.success(false)
                        }
                    }

                    "authenticatePrivateSpace" -> {
                        authenticatePrivateSpace(result)
                    }

                    "updateMediaNotification" -> {
                        val title = call.argument<String>("title")?.trim() ?: "棱镜直播"
                        val subtitle = call.argument<String>("subtitle")?.trim() ?: "后台播放中"
                        val isPlaying = call.argument<Boolean>("isPlaying") ?: true
                        ensureNotificationPermissionOnce()
                        MediaPlaybackService.update(this, title, subtitle, isPlaying)
                        result.success(null)
                    }

                    "stopMediaNotification" -> {
                        MediaPlaybackService.stop(this)
                        result.success(null)
                    }

                    else -> result.notImplemented()
                }
            }
    }

    private fun ensureNotificationPermissionOnce() {
        if (notifPermissionRequested) return
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            if (checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) !=
                PackageManager.PERMISSION_GRANTED
            ) {
                notifPermissionRequested = true
                requestPermissions(
                    arrayOf(Manifest.permission.POST_NOTIFICATIONS),
                    REQ_POST_NOTIFICATIONS,
                )
            }
        }
    }

    private fun authenticatePrivateSpace(result: MethodChannel.Result) {
        val km = getSystemService(Context.KEYGUARD_SERVICE) as? KeyguardManager
        if (km == null || !km.isDeviceSecure) {
            result.success("no_device_credential")
            return
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            try {
                var finished = false
                val done = { status: String ->
                    if (!finished) {
                        finished = true
                        result.success(status)
                    }
                }
                val prompt = BiometricPrompt.Builder(this)
                    .setTitle("解锁私密空间")
                    .setSubtitle("请验证系统生物识别或锁屏凭据")
                    .setAllowedAuthenticators(
                        BiometricManager.Authenticators.BIOMETRIC_WEAK or
                            BiometricManager.Authenticators.DEVICE_CREDENTIAL,
                    )
                    .build()
                prompt.authenticate(
                    CancellationSignal(),
                    mainExecutor,
                    object : BiometricPrompt.AuthenticationCallback() {
                        override fun onAuthenticationSucceeded(
                            authResult: BiometricPrompt.AuthenticationResult?,
                        ) {
                            done("authenticated")
                        }

                        override fun onAuthenticationError(
                            errorCode: Int,
                            errString: CharSequence?,
                        ) {
                            if (errorCode == BiometricPrompt.BIOMETRIC_ERROR_USER_CANCELED ||
                                errorCode == BiometricPrompt.BIOMETRIC_ERROR_CANCELED
                            ) {
                                done("cancelled")
                            } else if (errorCode == BiometricPrompt.BIOMETRIC_ERROR_NO_DEVICE_CREDENTIAL) {
                                done("no_device_credential")
                            } else {
                                done("error")
                            }
                        }
                    },
                )
            } catch (_: Throwable) {
                result.success("error")
            }
            return
        }
        try {
            @Suppress("DEPRECATION")
            val intent = km.createConfirmDeviceCredentialIntent("解锁私密空间", "验证身份以访问受保护内容")
            if (intent == null) {
                result.success("no_device_credential")
                return
            }
            pendingAuthResult?.success("cancelled")
            pendingAuthResult = result
            @Suppress("DEPRECATION")
            startActivityForResult(intent, REQ_CONFIRM_CREDENTIAL)
        } catch (_: Throwable) {
            pendingAuthResult = null
            result.success("error")
        }
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        @Suppress("DEPRECATION")
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode == REQ_CONFIRM_CREDENTIAL) {
            val cb = pendingAuthResult
            pendingAuthResult = null
            cb?.success(if (resultCode == Activity.RESULT_OK) "authenticated" else "cancelled")
        }
    }

    override fun onDestroy() {
        MediaPlaybackService.actionListener = null
        offlineTranslateChannel.dispose()
        super.onDestroy()
    }

    override fun onPictureInPictureModeChanged(
        isInPictureInPictureMode: Boolean,
        newConfig: Configuration,
    ) {
        super.onPictureInPictureModeChanged(isInPictureInPictureMode, newConfig)
        platformChannel?.invokeMethod("onPipModeChanged", isInPictureInPictureMode)
    }

    private fun getOrCreateWrappingKey(): SecretKey {
        val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        val existing = ks.getKey(KEYSTORE_ALIAS, null)
        if (existing is SecretKey) return existing

        val gen = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        val spec = KeyGenParameterSpec.Builder(
            KEYSTORE_ALIAS,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
        )
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .build()
        gen.init(spec)
        return gen.generateKey()
    }

    private fun getOrCreateVaultMasterKeyHex(): String {
        val prefs = getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val ctB64 = prefs.getString(PREF_KEY_CT, null)
        val ivB64 = prefs.getString(PREF_KEY_IV, null)
        val wrapKey = getOrCreateWrappingKey()

        val rawBytes: ByteArray = if (ctB64 != null && ivB64 != null) {
            try {
                val cipher = Cipher.getInstance("AES/GCM/NoPadding")
                val iv = Base64.decode(ivB64, Base64.NO_WRAP)
                val ct = Base64.decode(ctB64, Base64.NO_WRAP)
                cipher.init(Cipher.DECRYPT_MODE, wrapKey, GCMParameterSpec(128, iv))
                cipher.doFinal(ct)
            } catch (t: Throwable) {
                throw VaultKeyDecryptException(
                    "AndroidKeyStore failed to unwrap existing Vault master key; refusing silent overwrite",
                    t,
                )
            }
        } else {
            generateAndPersistMasterKey(wrapKey, prefs)
        }

        val sb = StringBuilder(rawBytes.size * 2)
        for (b in rawBytes) {
            sb.append(String.format("%02x", b))
        }
        return sb.toString()
    }

    private class VaultKeyDecryptException(
        message: String,
        cause: Throwable,
    ) : Exception(message, cause)

    private fun forceResetVaultMasterKeyHex(): String {
        val prefs = getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val wrapKey = getOrCreateWrappingKey()
        val rawBytes = generateAndPersistMasterKey(wrapKey, prefs)
        val sb = StringBuilder(rawBytes.size * 2)
        for (b in rawBytes) {
            sb.append(String.format("%02x", b))
        }
        return sb.toString()
    }

    private fun generateAndPersistMasterKey(
        wrapKey: SecretKey,
        prefs: android.content.SharedPreferences,
    ): ByteArray {
        val raw = ByteArray(32)
        SecureRandom().nextBytes(raw)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, wrapKey)
        val ct = cipher.doFinal(raw)
        prefs.edit()
            .putString(PREF_KEY_CT, Base64.encodeToString(ct, Base64.NO_WRAP))
            .putString(PREF_KEY_IV, Base64.encodeToString(cipher.iv, Base64.NO_WRAP))
            .apply()
        return raw
    }

    private fun showWebViewLoginDialog(
        loginUrl: String,
        cookieDomains: List<String>,
        requiredCookies: List<String>,
        successHints: List<String>,
        userAgent: String,
        result: MethodChannel.Result,
    ) {
        val mainHandler = Handler(Looper.getMainLooper())
        mainHandler.post {
            var completed = false
            val finish = { value: String? ->
                if (!completed) {
                    completed = true
                    result.success(value)
                }
            }

            val cookieManager = CookieManager.getInstance()
            cookieManager.setAcceptCookie(true)

            val collectScopedCookies = { currentUrl: String? ->
                val merged = LinkedHashMap<String, String>()
                val targets = LinkedHashSet<String>()
                if (!currentUrl.isNullOrBlank()) targets.add(currentUrl)
                for (d in cookieDomains) {
                    val clean = d.trim().trimStart('.').lowercase()
                    if (clean.isNotEmpty()) {
                        targets.add("https://$clean/")
                    }
                }
                for (t in targets) {
                    val raw = cookieManager.getCookie(t) ?: continue
                    for (pair in raw.split(';')) {
                        val idx = pair.indexOf('=')
                        if (idx <= 0) continue
                        val k = pair.substring(0, idx).trim()
                        val v = pair.substring(idx + 1).trim()
                        if (k.isNotEmpty() && v.isNotEmpty()) {
                            merged[k] = v
                        }
                    }
                }
                merged
            }

            val toHeader = { map: Map<String, String> ->
                map.entries.joinToString("; ") { "${it.key}=${it.value}" }
            }

            val dialog = Dialog(this, android.R.style.Theme_Black_NoTitleBar_Fullscreen)
            val root = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                setBackgroundColor(Color.parseColor("#0B0B10"))
            }

            val bar = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                setBackgroundColor(Color.parseColor("#14141A"))
                setPadding(24, 32, 24, 24)
            }
            val titleView = TextView(this).apply {
                text = "官方 HTTPS 验证登录"
                setTextColor(Color.WHITE)
                textSize = 15f
                layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
            }
            val webView = WebView(this)
            val doneBtn = Button(this).apply {
                text = "完成"
                setOnClickListener {
                    cookieManager.flush()
                    val cookies = collectScopedCookies(webView.url)
                    dialog.dismiss()
                    val header = toHeader(cookies)
                    finish(if (header.isNotEmpty()) header else null)
                }
            }
            val cancelBtn = Button(this).apply {
                text = "取消"
                setOnClickListener {
                    dialog.dismiss()
                    finish(null)
                }
            }
            bar.addView(titleView)
            bar.addView(doneBtn)
            bar.addView(cancelBtn)

            cookieManager.setAcceptThirdPartyCookies(webView, true)
            webView.settings.apply {
                javaScriptEnabled = true
                domStorageEnabled = true
                mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
                if (userAgent.isNotBlank()) {
                    userAgentString = userAgent
                }
            }
            webView.webViewClient = object : WebViewClient() {
                override fun shouldOverrideUrlLoading(
                    view: WebView?,
                    request: WebResourceRequest?,
                ): Boolean {
                    val uri: Uri = request?.url ?: return false
                    return uri.scheme != "https" && uri.scheme != "about"
                }

                override fun onPageFinished(view: WebView?, url: String?) {
                    super.onPageFinished(view, url)
                    if (url.isNullOrBlank()) return
                    cookieManager.flush()
                    val cookies = collectScopedCookies(url)
                    val hasRequired = requiredCookies.isNotEmpty() &&
                        requiredCookies.all { req -> cookies.containsKey(req) }
                    val matchesHint = successHints.any { hint ->
                        hint.isNotBlank() && url.startsWith(hint, ignoreCase = true)
                    }
                    if (hasRequired && matchesHint) {
                        dialog.dismiss()
                        finish(toHeader(cookies))
                    }
                }
            }
            webView.loadUrl(loginUrl)

            root.addView(
                bar,
                LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ),
            )
            root.addView(
                webView,
                LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    0,
                    1f,
                ),
            )
            dialog.setContentView(root)
            dialog.setOnCancelListener { finish(null) }
            dialog.setOnDismissListener {
                webView.stopLoading()
                webView.destroy()
            }
            dialog.show()
        }
    }
}
