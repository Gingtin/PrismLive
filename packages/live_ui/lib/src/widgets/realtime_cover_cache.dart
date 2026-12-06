import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';

final class _CoverNotifier extends ValueNotifier<Uint8List?> {
  new(super._value);

  bool get isObserved => hasListeners;
}

/// In-memory LRU and reactive cache for real-time video snapshots of live rooms.
///
/// When a room is watched, the player captures high-fidelity video frames and stores
/// them here indexed by identityKey. Room cards and previews can subscribe
/// to updates and display live snapshots rather than static profile posters.
abstract final class RealtimeCoverCache {
  /// Maximum number of cached snapshot entries retained in memory.
  static const int maxEntries = 32;

  /// Maximum combined byte size of raw encoded snapshots retained in memory.
  static const int maxTotalBytes = 8 * 1024 * 1024;

  /// Upper limit for a single captured snapshot to avoid extreme allocations.
  static const int maxSingleFrameBytes = 2 * 1024 * 1024;

  static final Map<String, Uint8List> _frames = {};
  static final Map<String, _CoverNotifier> _notifiers = {};
  static int _totalBytes = 0;

  /// Current number of cached frame entries.
  static int get length => _frames.length;

  /// Current combined byte size of cached frame entries.
  static int get totalBytes => _totalBytes;

  /// Retrieves the cached frame bytes for [identityKey], refreshing LRU order.
  static Uint8List? get(String? identityKey) {
    if (identityKey == null || identityKey.isEmpty) return null;
    final bytes = _frames.remove(identityKey);
    if (bytes == null) return null;
    _frames[identityKey] = bytes;
    return bytes;
  }

  /// Returns a reactive [ValueNotifier] for [identityKey].
  static ValueNotifier<Uint8List?> notifier(String identityKey) {
    return _notifiers.putIfAbsent(identityKey, () => _CoverNotifier(_frames[identityKey]));
  }

  /// Stores a captured video frame for [identityKey] and notifies listeners.
  static void put(String identityKey, Uint8List bytes) {
    if (identityKey.isEmpty || bytes.isEmpty || bytes.length > maxSingleFrameBytes) return;
    final existing = _frames.remove(identityKey);
    if (existing != null) {
      _totalBytes -= existing.length;
    }
    while (_frames.isNotEmpty && (_frames.length >= maxEntries || _totalBytes + bytes.length > maxTotalBytes)) {
      _evictKey(_frames.keys.first);
    }
    _frames[identityKey] = bytes;
    _totalBytes += bytes.length;
    final n = _notifiers[identityKey];
    if (n != null) {
      n.value = bytes;
    }
  }

  /// Removes the cached frame for [identityKey].
  static void remove(String identityKey) {
    _evictKey(identityKey);
  }

  /// Trims the oldest cached frames down to [keepEntries] / [keepBytes].
  static void trim({int keepEntries = 8, int keepBytes = 2 * 1024 * 1024}) {
    while (_frames.isNotEmpty && (_frames.length > keepEntries || _totalBytes > keepBytes)) {
      _evictKey(_frames.keys.first);
    }
    _pruneUnobservedNotifiers();
  }

  /// Clears all cached frames.
  static void clear() {
    _frames.clear();
    _totalBytes = 0;
    for (final key in _notifiers.keys.toList()) {
      _resetOrDisposeNotifier(key, _notifiers[key]!);
    }
  }

  static void _evictKey(String key) {
    final removed = _frames.remove(key);
    if (removed != null) {
      _totalBytes -= removed.length;
    }
    final n = _notifiers[key];
    if (n != null) {
      _resetOrDisposeNotifier(key, n);
    }
  }

  static void _resetOrDisposeNotifier(String key, _CoverNotifier n) {
    final observed = (n..value = null).isObserved;
    if (!observed) {
      _notifiers.remove(key);
      n.dispose();
    }
  }

  static void _pruneUnobservedNotifiers() {
    for (final key in _notifiers.keys.toList()) {
      if (_frames.containsKey(key)) continue;
      final n = _notifiers[key]!;
      if (!n.isObserved) {
        _notifiers.remove(key);
        n.dispose();
      }
    }
  }
}

/// A widget that displays the real-time captured video frame if available in
/// [RealtimeCoverCache], falling back to [fallback].
class RealtimeCoverView extends StatelessWidget {
  /// Creates the view.
  const new({required this.identityKey, required this.fallback, this.showIndicator = true, super.key});

  /// The room identity key.
  final String? identityKey;

  /// Fallback widget when no realtime capture is in cache.
  final Widget fallback;

  /// Whether to show a subtle "实时画面" indicator when displaying a captured frame.
  final bool showIndicator;

  @override
  Widget build(BuildContext context) {
    final key = identityKey;
    if (key == null || key.isEmpty) return fallback;

    return ValueListenableBuilder<Uint8List?>(
      valueListenable: RealtimeCoverCache.notifier(key),
      builder: (context, bytes, _) {
        if (bytes == null || bytes.isEmpty) {
          return fallback;
        }
        return Stack(
          fit: StackFit.expand,
          children: [
            LayoutBuilder(
              builder: (context, constraints) {
                final width = constraints.maxWidth.isFinite ? constraints.maxWidth : 240.0;
                final cacheWidth = (width * MediaQuery.devicePixelRatioOf(context)).round().clamp(240, 720);
                return Image.memory(bytes, fit: BoxFit.cover, cacheWidth: cacheWidth, gaplessPlayback: true);
              },
            ),
            if (showIndicator)
              Positioned(
                top: 6,
                right: 6,
                child: Container(
                  padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 2),
                  decoration: BoxDecoration(
                    color: Colors.black.withValues(alpha: 0.65),
                    borderRadius: BorderRadius.circular(4),
                  ),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Container(
                        width: 6,
                        height: 6,
                        decoration: const BoxDecoration(color: Color(0xFF4CAF50), shape: BoxShape.circle),
                      ),
                      const SizedBox(width: 4),
                      Text(
                        '实时',
                        style: Theme.of(context).textTheme.labelSmall
                            ?.copyWith(color: Colors.white, fontWeight: FontWeight.w600, height: 1.1),
                      ),
                    ],
                  ),
                ),
              ),
          ],
        );
      },
    );
  }
}
