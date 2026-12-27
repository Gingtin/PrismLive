import 'dart:io';
import 'dart:math';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

/// Host OS platform bridge backed by `MainActivity.kt` on Android
/// (`MethodChannel("com.mystyle.prism/platform")`) and persistent cross-platform
/// OS user-data directory + CSPRNG Vault key storage on Windows / Linux / macOS / iOS.
class PrismPlatformBridge {
  PrismPlatformBridge._();

  static const MethodChannel _channel = MethodChannel(
    'com.mystyle.prism/platform',
  );

  /// Emits `true` while the Android Activity is displayed inside a native PiP window.
  static final ValueNotifier<bool> inPipMode = ValueNotifier<bool>(false);
  static void Function(String action)? _mediaActionListener;
  static bool _handlerRegistered = false;
  static final RegExp _hex64Pattern = RegExp(r'^[0-9a-fA-F]{64}$');

  static void setMediaActionListener(void Function(String action)? listener) {
    _mediaActionListener = listener;
    _ensureHandler();
  }

  static void _ensureHandler() {
    if (_handlerRegistered || !Platform.isAndroid) return;
    _handlerRegistered = true;
    _channel.setMethodCallHandler((call) async {
      if (call.method == 'onPipModeChanged') {
        inPipMode.value = call.arguments == true;
      } else if (call.method == 'onMediaAction') {
        final action = call.arguments?.toString();
        if (action != null && action.isNotEmpty) {
          _mediaActionListener?.call(action);
        }
      }
    });
  }

  /// Triggers Android biometric / device-credential prompt for Private Space unlock.
  /// Returns `'authenticated'`, `'cancelled'`, `'no_device_credential'`, or `'error'`.
  static Future<String> authenticatePrivateSpace() async {
    if (!Platform.isAndroid) return 'no_device_credential';
    try {
      return await _channel.invokeMethod<String>('authenticatePrivateSpace') ??
          'error';
    } on Object {
      return 'error';
    }
  }

  /// Updates the Android foreground MediaSession notification for background listening.
  static Future<void> updateMediaNotification({
    required String title,
    required String subtitle,
    required bool isPlaying,
  }) async {
    if (!Platform.isAndroid) return;
    _ensureHandler();
    try {
      await _channel.invokeMethod<void>('updateMediaNotification', {
        'title': title,
        'subtitle': subtitle,
        'isPlaying': isPlaying,
      });
    } on Object {
      // Best-effort notification update.
    }
  }

  /// Stops and removes the Android foreground MediaSession notification.
  static Future<void> stopMediaNotification() async {
    if (!Platform.isAndroid) return;
    try {
      await _channel.invokeMethod<void>('stopMediaNotification');
    } on Object {
      // Best-effort notification cleanup.
    }
  }

  /// Requests native Android Picture-in-Picture mode (API 26+).
  static Future<bool> enterPipMode({int width = 16, int height = 9}) async {
    if (!Platform.isAndroid) return false;
    _ensureHandler();
    try {
      return await _channel.invokeMethod<bool>('enterPipMode', {
            'width': width,
            'height': height,
          }) ??
          false;
    } on Object {
      return false;
    }
  }

  /// Resolves a writable, persistent application data directory across Android,
  /// Windows, macOS, Linux, and iOS so SQLite WAL and zero-copy recordings
  /// never silently drop to an ephemeral in-memory store.
  static Future<String?> getAppFilesDir() async {
    final envDir = Platform.environment['PRISM_DATA_DIR']?.trim();
    if (envDir != null && envDir.isNotEmpty) {
      return _ensureDir(envDir);
    }

    if (Platform.isAndroid) {
      try {
        final androidDir = await _channel.invokeMethod<String>(
          'getAppFilesDir',
        );
        if (androidDir != null && androidDir.trim().isNotEmpty) {
          return _ensureDir(androidDir.trim());
        }
      } on Object catch (e) {
        debugPrint('PrismPlatformBridge.getAppFilesDir failed: $e');
      }
    }

    final sep = Platform.pathSeparator;
    final env = Platform.environment;
    String? candidate;
    if (Platform.isWindows) {
      final base = env['LOCALAPPDATA'] ?? env['APPDATA'] ?? env['USERPROFILE'];
      if (base != null && base.isNotEmpty) {
        candidate = '$base${sep}PrismLive';
      }
    } else if (Platform.isMacOS) {
      final home = env['HOME'];
      if (home != null && home.isNotEmpty) {
        candidate =
            '$home${sep}Library${sep}Application Support${sep}PrismLive';
      }
    } else if (Platform.isLinux) {
      final xdg = env['XDG_DATA_HOME'];
      final home = env['HOME'];
      if (xdg != null && xdg.isNotEmpty) {
        candidate = '$xdg${sep}prismlive';
      } else if (home != null && home.isNotEmpty) {
        candidate = '$home$sep.local${sep}share${sep}prismlive';
      }
    } else if (Platform.isIOS) {
      final home = env['HOME'];
      if (home != null && home.isNotEmpty) {
        candidate = '$home${sep}Documents${sep}PrismLive';
      }
    }

    if (candidate != null) {
      final ensured = _ensureDir(candidate);
      if (ensured != null) return ensured;
    }
    return _ensureDir('${Directory.systemTemp.path}${sep}prismlive_v6');
  }

  static String? _ensureDir(String path) {
    try {
      final dir = Directory(path);
      if (!dir.existsSync()) {
        dir.createSync(recursive: true);
      }
      return dir.path;
    } on Object catch (e) {
      debugPrint('PrismPlatformBridge._ensureDir($path) failed: $e');
      return null;
    }
  }

  /// Obtains the 32-byte (64 hex chars) AES-256-GCM Vault master key from Android
  /// Keystore on Android, or persists a CSPRNG key inside the user's protected app
  /// data directory on desktop hosts.
  static Future<String?> getOrCreateVaultMasterKeyHex({
    String? filesDir,
  }) async {
    final envKey = Platform.environment['PRISM_VAULT_KEY_HEX']?.trim();
    if (envKey != null && _hex64Pattern.hasMatch(envKey)) {
      return envKey.toLowerCase();
    }

    if (Platform.isAndroid) {
      try {
        final key = await _channel.invokeMethod<String>(
          'getOrCreateVaultMasterKeyHex',
        );
        if (key != null && _hex64Pattern.hasMatch(key.trim())) {
          return key.trim().toLowerCase();
        }
      } on Object catch (e) {
        debugPrint(
          'PrismPlatformBridge.getOrCreateVaultMasterKeyHex failed: $e',
        );
      }
    }

    final baseDir = filesDir ?? await getAppFilesDir();
    if (baseDir == null || baseDir.isEmpty) return null;
    final keyFile = File('$baseDir${Platform.pathSeparator}.prism_vault.key');
    try {
      if (keyFile.existsSync()) {
        final existing = keyFile.readAsStringSync().trim();
        if (_hex64Pattern.hasMatch(existing)) {
          return existing.toLowerCase();
        }
      }
      final rng = Random.secure();
      final sb = StringBuffer();
      for (var i = 0; i < 32; i++) {
        sb.write(rng.nextInt(256).toRadixString(16).padLeft(2, '0'));
      }
      final generated = sb.toString();
      final tmpFile = File('${keyFile.path}.tmp');
      tmpFile.writeAsStringSync(generated, flush: true);
      tmpFile.renameSync(keyFile.path);
      return generated;
    } on Object catch (e) {
      debugPrint('PrismPlatformBridge desktop vault key init failed: $e');
      return null;
    }
  }

  /// Opens a visible HTTPS WebView dialog on Android for user-owned authentication
  /// or region verification and returns domain-scoped `Cookie` header text (or null).
  static Future<String?> openWebViewLogin({
    required String loginUrl,
    required List<String> cookieDomains,
    required List<String> requiredCookieNames,
    required List<String> successUrlHints,
    required String userAgent,
  }) async {
    if (!Platform.isAndroid) return null;
    try {
      return await _channel.invokeMethod<String>('openWebViewLogin', {
        'loginUrl': loginUrl,
        'cookieDomains': cookieDomains,
        'requiredCookieNames': requiredCookieNames,
        'successUrlHints': successUrlHints,
        'userAgent': userAgent,
      });
    } on Object catch (e) {
      debugPrint('PrismPlatformBridge.openWebViewLogin failed: $e');
      return null;
    }
  }

  /// Sets per-window brightness on Android (`0.05..1.0`, or `<0` to reset to system default).
  static Future<void> setScreenBrightness(double value) async {
    if (!Platform.isAndroid) return;
    try {
      await _channel.invokeMethod<void>('setScreenBrightness', {
        'value': value,
      });
    } on Object {
      // Ignore on unsupported hosts/tests.
    }
  }

  /// Restores system default screen brightness on Android.
  static Future<void> resetScreenBrightness() => setScreenBrightness(-1.0);

  /// Keeps the Android screen awake during active video playback.
  static Future<void> setKeepScreenOn(bool enabled) async {
    if (!Platform.isAndroid) return;
    try {
      await _channel.invokeMethod<void>('setKeepScreenOn', {
        'enabled': enabled,
      });
    } on Object {
      // Ignore on unsupported hosts/tests.
    }
  }
}
