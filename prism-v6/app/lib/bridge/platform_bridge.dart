import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

/// Host OS platform bridge backed by `MainActivity.kt` on Android
/// (`MethodChannel("com.mystyle.prism/platform")`) and safe temp/env fallbacks
/// on desktop / headless widget tests.
class PrismPlatformBridge {
  PrismPlatformBridge._();

  static const MethodChannel _channel = MethodChannel(
    'com.mystyle.prism/platform',
  );

  static Future<String?> getAppFilesDir() async {
    if (Platform.isAndroid) {
      try {
        return await _channel.invokeMethod<String>('getAppFilesDir');
      } on Object catch (e) {
        debugPrint('PrismPlatformBridge.getAppFilesDir failed: $e');
      }
    }
    return null;
  }

  static Future<String?> getOrCreateVaultMasterKeyHex() async {
    if (Platform.isAndroid) {
      try {
        return await _channel.invokeMethod<String>(
          'getOrCreateVaultMasterKeyHex',
        );
      } on Object catch (e) {
        debugPrint(
          'PrismPlatformBridge.getOrCreateVaultMasterKeyHex failed: $e',
        );
      }
    }
    return null;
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
