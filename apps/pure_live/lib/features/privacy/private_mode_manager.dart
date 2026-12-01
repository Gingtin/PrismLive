import 'dart:async';
import 'dart:convert';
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

  String? _hashedPin;
  String? _pinSalt;

  /// Whether a custom PIN lock is currently configured.
  bool get hasPin => _hashedPin != null && _pinSalt != null;

  final Map<String, String> _sandboxedSessionTokens = {};
  final Map<String, Uint8List> _volatileThumbnailCache = {};

  /// Sets or updates the 6-digit access PIN.
  void setPin(String pin) {
    if (pin.length != 6 || int.tryParse(pin) == null) {
      throw ArgumentError.value(pin, 'pin', 'PIN must be exactly 6 digits');
    }
    final random = Random.secure();
    final saltBytes = List<int>.generate(16, (_) => random.nextInt(256));
    final salt = base64Url.encode(saltBytes);
    final hash = sha256.convert(utf8.encode('$salt:$pin')).toString();

    _pinSalt = salt;
    _hashedPin = hash;
    notifyListeners();
  }

  /// Verifies a candidate PIN against the stored hash.
  bool verifyPin(String pin) {
    if (_hashedPin == null || _pinSalt == null) return false;
    final candidateHash = sha256.convert(utf8.encode('$_pinSalt:$pin')).toString();
    return candidateHash == _hashedPin;
  }

  /// Clears the configured PIN lock.
  void clearPin() {
    _hashedPin = null;
    _pinSalt = null;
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

  Future<bool?> _promptPinDialog(BuildContext context) {
    final pinController = TextEditingController();
    String? errorMessage;

    return showDialog<bool>(
      context: context,
      barrierDismissible: false,
      builder: (ctx) => StatefulBuilder(
        builder: (context, setState) {
          final theme = Theme.of(context);
          void submit() {
            final pin = pinController.text.trim();
            if (verifyPin(pin)) {
              Navigator.of(ctx).pop(true);
            } else {
              setState(() => errorMessage = i18n('private_mode_pin_error'));
            }
          }

          return AlertDialog(
            icon: Icon(Icons.lock_outline, size: 36, color: theme.colorScheme.primary),
            title: Text(i18n('private_mode_pin_title')),
            content: Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                Text(i18n('private_mode_pin_desc'), style: const TextStyle(fontSize: 13)),
                const SizedBox(height: 16),
                TextField(
                  controller: pinController,
                  autofocus: true,
                  obscureText: true,
                  maxLength: 6,
                  keyboardType: TextInputType.number,
                  inputFormatters: [FilteringTextInputFormatter.digitsOnly],
                  decoration: InputDecoration(
                    hintText: i18n('private_mode_pin_hint'),
                    errorText: errorMessage,
                    border: const OutlineInputBorder(),
                    counterText: '',
                  ),
                  onSubmitted: (_) => submit(),
                ),
              ],
            ),
            actions: [
              TextButton(onPressed: () => Navigator.of(ctx).pop(false), child: Text(i18n('cancel'))),
              FilledButton(onPressed: submit, child: Text(i18n('private_mode_unlock_action'))),
            ],
          );
        },
      ),
    );
  }

  Future<bool?> _promptPrivateModeDialog(BuildContext context) => showDialog<bool>(
    context: context,
    barrierDismissible: false,
    builder: (ctx) {
      final scheme = Theme.of(ctx).colorScheme;
      Widget detail(IconData icon, String text) => Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Icon(icon, size: 16, color: scheme.primary),
          const SizedBox(width: 8),
          Expanded(child: Text(text, style: const TextStyle(fontSize: 12))),
        ],
      );

      return AlertDialog(
        icon: Icon(Icons.shield_outlined, size: 36, color: scheme.primary),
        title: Text(i18n('private_mode_unlock_title')),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(i18n('private_mode_unlock_desc'), style: TextStyle(fontSize: 13, color: scheme.onSurface)),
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
