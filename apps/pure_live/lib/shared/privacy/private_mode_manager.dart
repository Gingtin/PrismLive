import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:isolate';
import 'dart:math';

import 'package:crypto/crypto.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:live_core/live_core.dart';
import 'package:pure_live/i18n/i18n.dart';

/// Keeps user-added private sources hidden, isolated and free of persistent
/// session artifacts until private mode is explicitly unlocked.
class PrivateModeManager extends ChangeNotifier {
  new _();

  /// The process-wide privacy manager.
  static final instance = PrivateModeManager._();

  static const MethodChannel _shieldChannel = MethodChannel('com.mystyle.purelive/privacy_shield');

  bool _isUnlocked = false;

  /// Whether user-added private sources are currently visible.
  bool get isUnlocked => _isUnlocked;

  /// Unlocks private mode for test environments without opening UI dialogs.
  @visibleForTesting
  void unlockForTesting() {
    _isUnlocked = true;
    notifyListeners();
  }

  static const int _pbkdf2Iterations = 100000;
  static const int _maxFailedAttempts = 5;
  static const Duration _lockoutDuration = Duration(seconds: 30);

  String? _hashedPin;
  String? _pinSalt;
  bool _autoLockOnBackground = true;
  bool _stealthMode = false;
  int _failedAttempts = 0;
  DateTime? _lockedUntil;
  File? _vaultFile;

  /// Whether a custom PIN lock is currently configured.
  bool get hasPin => _hashedPin != null && _pinSalt != null;

  /// Whether private mode automatically locks when the app is backgrounded.
  bool get autoLockOnBackground => _autoLockOnBackground;

  /// Whether overt private-mode toggles are hidden behind stealth triggers.
  bool get stealthMode => _stealthMode;

  /// Remaining lockout duration after too many wrong PIN attempts, or null.
  Duration? get remainingLockout {
    final until = _lockedUntil;
    if (until == null) return null;
    final left = until.difference(DateTime.now());
    if (left <= Duration.zero) {
      _lockedUntil = null;
      _failedAttempts = 0;
      return null;
    }
    return left;
  }

  final Map<String, String> _sandboxedSessionTokens = {};
  final Map<String, Uint8List> _volatileThumbnailCache = {};

  /// Attaches a local vault metadata file for cold-start persistence of PIN & rules.
  Future<void> attachVaultFile(File file) async {
    _vaultFile = file;
    try {
      if (!file.existsSync()) return;
      final decoded = jsonDecode(await file.readAsString());
      if (decoded is! Map<String, dynamic>) return;
      _pinSalt = decoded['salt'] as String?;
      _hashedPin = decoded['hash'] as String?;
      _autoLockOnBackground = decoded['autoLockOnBackground'] as bool? ?? true;
      _stealthMode = decoded['stealthMode'] as bool? ?? false;
      _failedAttempts = (decoded['failedAttempts'] as num?)?.toInt() ?? 0;
      final lockedUntilMs = (decoded['lockedUntilMs'] as num?)?.toInt();
      _lockedUntil = lockedUntilMs != null ? DateTime.fromMillisecondsSinceEpoch(lockedUntilMs) : null;
      notifyListeners();
    } on Object catch (_) {}
  }

  Future<void> _persistVault() async {
    final file = _vaultFile;
    if (file == null) return;
    try {
      await file.parent.create(recursive: true);
      final tmp = File('${file.path}.tmp');
      await tmp.writeAsString(
        jsonEncode({
          if (_pinSalt != null) 'salt': _pinSalt,
          if (_hashedPin != null) 'hash': _hashedPin,
          'autoLockOnBackground': _autoLockOnBackground,
          'stealthMode': _stealthMode,
          'failedAttempts': _failedAttempts,
          if (_lockedUntil != null) 'lockedUntilMs': _lockedUntil!.millisecondsSinceEpoch,
        }),
        flush: true,
      );
      await tmp.rename(file.path);
    } on Object catch (_) {}
  }

  /// Updates background auto-lock preference.
  // ignore: avoid_positional_boolean_parameters
  void setAutoLockOnBackground(bool enabled) {
    if (_autoLockOnBackground == enabled) return;
    _autoLockOnBackground = enabled;
    unawaited(_persistVault());
    notifyListeners();
  }

  /// Updates stealth-mode preference.
  // ignore: avoid_positional_boolean_parameters
  void setStealthMode(bool enabled) {
    if (_stealthMode == enabled) return;
    _stealthMode = enabled;
    unawaited(_persistVault());
    notifyListeners();
  }

  static String _derivePinHash(String pin, String saltB64) {
    final salt = base64Url.decode(saltB64);
    final password = utf8.encode(pin);
    final hmac = Hmac(sha256, password);
    final block1 = List<int>.from(salt)..addAll(const [0, 0, 0, 1]);
    var u = hmac.convert(block1).bytes;
    final out = List<int>.from(u);
    for (var i = 1; i < _pbkdf2Iterations; i++) {
      u = hmac.convert(u).bytes;
      for (var j = 0; j < out.length; j++) {
        out[j] ^= u[j];
      }
    }
    return base64Url.encode(out);
  }

  static bool _constantTimeEquals(String a, String b) {
    if (a.length != b.length) return false;
    var diff = 0;
    for (var i = 0; i < a.length; i++) {
      diff |= a.codeUnitAt(i) ^ b.codeUnitAt(i);
    }
    return diff == 0;
  }

  /// Sets or updates the 6-digit access PIN (PBKDF2-HMAC-SHA256, 100k rounds).
  void setPin(String pin) {
    if (pin.length != 6 || int.tryParse(pin) == null) {
      throw ArgumentError.value(pin, 'pin', 'PIN must be exactly 6 digits');
    }
    final random = Random.secure();
    final saltBytes = List<int>.generate(16, (_) => random.nextInt(256));
    final salt = base64Url.encode(saltBytes);
    final hash = _derivePinHash(pin, salt);

    _pinSalt = salt;
    _hashedPin = hash;
    _failedAttempts = 0;
    _lockedUntil = null;
    unawaited(_persistVault());
    notifyListeners();
  }

  /// Verifies a candidate PIN against the stored hash with brute-force backoff.
  bool verifyPin(String pin) {
    if (_hashedPin == null || _pinSalt == null) return false;
    if (remainingLockout != null) return false;
    final candidateHash = _derivePinHash(pin, _pinSalt!);
    if (_constantTimeEquals(candidateHash, _hashedPin!)) {
      _failedAttempts = 0;
      _lockedUntil = null;
      return true;
    }
    _failedAttempts++;
    if (_failedAttempts >= _maxFailedAttempts) {
      _lockedUntil = DateTime.now().add(_lockoutDuration);
    }
    unawaited(_persistVault());
    return false;
  }

  /// Verifies a candidate PIN off the UI isolate to prevent 100k PBKDF2 jank.
  Future<bool> verifyPinAsync(String pin) async {
    final storedHash = _hashedPin;
    final storedSalt = _pinSalt;
    if (storedHash == null || storedSalt == null) return false;
    if (remainingLockout != null) return false;
    final candidateHash = await Isolate.run(() => _derivePinHash(pin, storedSalt));
    if (_constantTimeEquals(candidateHash, storedHash)) {
      _failedAttempts = 0;
      _lockedUntil = null;
      unawaited(_persistVault());
      return true;
    }
    _failedAttempts++;
    if (_failedAttempts >= _maxFailedAttempts) {
      _lockedUntil = DateTime.now().add(_lockoutDuration);
    }
    unawaited(_persistVault());
    return false;
  }

  /// Clears the configured PIN lock.
  void clearPin() {
    _hashedPin = null;
    _pinSalt = null;
    _failedAttempts = 0;
    _lockedUntil = null;
    unawaited(_persistVault());
    notifyListeners();
  }

  /// Stores a volatile session token for a private source.
  void storeSandboxedToken(String platformId, String token) {
    if (!_isUnlocked) return;
    _sandboxedSessionTokens[platformId] = token;
  }

  /// Retrieves a sandboxed session token, or null if locked.
  String? getSandboxedToken(String platformId) {
    if (!_isUnlocked) return null;
    return _sandboxedSessionTokens[platformId];
  }

  /// Stores an in-memory thumbnail snapshot, never persisted to disk.
  void storeVolatileThumbnail(String key, Uint8List bytes) {
    if (!_isUnlocked) return;
    if (_volatileThumbnailCache.length >= 50) {
      _volatileThumbnailCache.remove(_volatileThumbnailCache.keys.first);
    }
    _volatileThumbnailCache[key] = bytes;
  }

  /// Retrieves an in-memory thumbnail snapshot, or null if locked.
  Uint8List? getVolatileThumbnail(String key) {
    if (!_isUnlocked) return null;
    return _volatileThumbnailCache[key];
  }

  Future<void> _updateWindowSecurity(bool secure) async {
    try {
      if (!kIsWeb && defaultTargetPlatform == TargetPlatform.android) {
        await _shieldChannel.invokeMethod<void>('setSecure', {'enabled': secure});
      }
    } on Object catch (_) {}
  }

  /// Locks private mode and wipes every volatile session artifact.
  void lock() {
    if (!_isUnlocked) return;
    _isUnlocked = false;
    _sandboxedSessionTokens.clear();
    _volatileThumbnailCache.clear();
    try {
      PaintingBinding.instance.imageCache.clear();
      PaintingBinding.instance.imageCache.clearLiveImages();
    } on Object catch (_) {}
    unawaited(_updateWindowSecurity(false));
    notifyListeners();
  }

  /// Hides private descriptors unless private mode is unlocked.
  List<SourceDescriptor> filterDescriptors(Iterable<SourceDescriptor> descriptors) {
    if (_isUnlocked) return descriptors.toList();
    return descriptors.where((d) => !d.isPrivate && !d.categories.contains(SourceCategory.privateContent)).toList();
  }

  /// Prompts for the private-mode PIN or confirmation before unlocking.
  Future<bool> requestUnlock(BuildContext context) async {
    if (_isUnlocked) return true;

    final verified = hasPin ? await _promptPinDialog(context) : await _promptPrivateModeDialog(context);
    if (verified != true) return false;

    _isUnlocked = true;
    unawaited(_updateWindowSecurity(true));
    notifyListeners();
    return true;
  }

  Future<bool?> _promptPinDialog(BuildContext context) async {
    final pinController = TextEditingController();
    String? errorMessage;
    var verifying = false;

    try {
      return await showDialog<bool>(
        context: context,
        barrierDismissible: false,
        builder: (ctx) => StatefulBuilder(
          builder: (context, setState) {
            final theme = Theme.of(context);
            Future<void> submit() async {
              if (verifying) return;
              final pin = pinController.text.trim();
              setState(() => verifying = true);
              final ok = await verifyPinAsync(pin);
              if (!ctx.mounted) return;
              if (ok) {
                Navigator.of(ctx).pop(true);
              } else {
                setState(() {
                  verifying = false;
                  errorMessage = i18n('private_mode_pin_error');
                });
              }
            }

            return AlertDialog(
              icon: Icon(Icons.lock_outline, size: 36, color: theme.colorScheme.primary),
              title: Text(i18n('private_mode_pin_title')),
              content: Column(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Text(i18n('private_mode_pin_desc'), style: theme.textTheme.bodyMedium),
                  const SizedBox(height: 16),
                  TextField(
                    controller: pinController,
                    autofocus: true,
                    obscureText: true,
                    enabled: !verifying,
                    maxLength: 6,
                    keyboardType: TextInputType.number,
                    inputFormatters: [FilteringTextInputFormatter.digitsOnly],
                    decoration: InputDecoration(
                      hintText: i18n('private_mode_pin_hint'),
                      errorText: errorMessage,
                      border: const OutlineInputBorder(),
                      counterText: '',
                    ),
                    onSubmitted: (_) => unawaited(submit()),
                  ),
                ],
              ),
              actions: [
                TextButton(
                  onPressed: verifying ? null : () => Navigator.of(ctx).pop(false),
                  child: Text(i18n('cancel')),
                ),
                FilledButton(
                  onPressed: verifying ? null : () => unawaited(submit()),
                  child: Text(i18n('private_mode_unlock_action')),
                ),
              ],
            );
          },
        ),
      );
    } finally {
      pinController.dispose();
    }
  }

  Future<bool?> _promptPrivateModeDialog(BuildContext context) => showDialog<bool>(
    context: context,
    barrierDismissible: false,
    builder: (ctx) {
      final theme = Theme.of(ctx);
      final scheme = theme.colorScheme;
      Widget detail(IconData icon, String text) => Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Icon(icon, size: 16, color: scheme.primary),
          const SizedBox(width: 8),
          Expanded(child: Text(text, style: theme.textTheme.bodySmall)),
        ],
      );

      return AlertDialog(
        icon: Icon(Icons.shield_outlined, size: 36, color: scheme.primary),
        title: Text(i18n('private_mode_unlock_title')),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              i18n('private_mode_unlock_desc'),
              style: theme.textTheme.bodyMedium?.copyWith(color: scheme.onSurface),
            ),
            const SizedBox(height: 12),
            detail(Icons.lock_outline, i18n('private_mode_user_added_desc')),
            const SizedBox(height: 6),
            detail(Icons.memory_outlined, i18n('private_mode_isolation_desc')),
            const SizedBox(height: 6),
            detail(Icons.visibility_off_outlined, i18n('private_mode_secure_desc')),
          ],
        ),
        actions: [
          TextButton(onPressed: () => Navigator.of(ctx).pop(false), child: Text(i18n('cancel'))),
          FilledButton(onPressed: () => Navigator.of(ctx).pop(true), child: Text(i18n('private_mode_confirm'))),
        ],
      );
    },
  );
}
