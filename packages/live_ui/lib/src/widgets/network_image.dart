import 'dart:async';

import 'package:cached_network_image/cached_network_image.dart';
import 'package:flutter/material.dart';
import 'package:flutter_cache_manager/flutter_cache_manager.dart';
import 'package:live_ui/src/scope.dart';

/// A cached network image the way 3.x's cards and avatars loaded theirs:
/// the cache manager, headers and cache epoch of [LiveUiScope], a decode
/// width, no fade, and the old picture kept while a new address loads.
class LiveNetworkImage extends StatelessWidget {
  /// Loads [url] (non-empty).
  const new({
    required this.url,
    required this.placeholder,
    required this.error,
    this.memCacheWidth,
    this.fit = BoxFit.cover,
    this.filterQuality = FilterQuality.low,
    super.key,
  });

  static const int _maxTrackedUrls = 64;
  static final ValueNotifier<int> _urlRevision = ValueNotifier(0);
  static final Map<String, int> _urlEpochs = {};

  /// Current invalidation epoch for [url], bumped by [invalidateUrl].
  static int epochForUrl(String url) => _urlEpochs[url] ?? 0;

  /// Invalidates only [url] (removing optional cache entries and bumping its
  /// local epoch) without rebuilding unrelated covers or images.
  static void invalidateUrl(String url, {BaseCacheManager? cacheManager, String? currentCacheKey}) {
    final trimmed = url.trim();
    if (trimmed.isEmpty) return;
    final next = (_urlEpochs.remove(trimmed) ?? 0) + 1;
    while (_urlEpochs.length >= _maxTrackedUrls) {
      _urlEpochs.remove(_urlEpochs.keys.first);
    }
    _urlEpochs[trimmed] = next;
    if (cacheManager != null) {
      if (currentCacheKey != null && currentCacheKey.trim().isNotEmpty) {
        unawaited(cacheManager.removeFile(currentCacheKey).then((_) {}, onError: (Object _) {}));
      }
      if (currentCacheKey != trimmed) {
        unawaited(cacheManager.removeFile(trimmed).then((_) {}, onError: (Object _) {}));
      }
    }
    _urlRevision.value++;
  }

  /// Clears per-URL invalidation tracking in tests.
  @visibleForTesting
  static void resetUrlInvalidations() {
    _urlEpochs.clear();
    _urlRevision.value = 0;
  }

  /// Image address.
  final String url;

  /// Shown while loading.
  final WidgetBuilder placeholder;

  /// Shown when loading fails.
  final WidgetBuilder error;

  /// Decoded width in physical pixels.
  final int? memCacheWidth;

  /// How the image fills its box.
  final BoxFit fit;

  /// How the decoded picture is scaled to the box (a tiny decode drawn
  /// large with [FilterQuality.medium] reads as a soft blur).
  final FilterQuality filterQuality;

  @override
  Widget build(BuildContext context) {
    final config = LiveUiScope.of(context);
    return ValueListenableBuilder<int>(
      valueListenable: _urlRevision,
      builder: (context, _, _) {
        final urlEpoch = epochForUrl(url);
        final combinedEpoch = config.imageCacheEpoch + urlEpoch;
        final effectiveUrl = combinedEpoch == 0 ? url : _bustCdnCache(url, combinedEpoch);
        final baseKey = config.imageCacheKey(url);
        final effectiveKey = urlEpoch == 0 ? baseKey : '$baseKey#u$urlEpoch';
        return CachedNetworkImage(
          imageUrl: effectiveUrl,
          cacheKey: effectiveKey,
          httpHeaders: config.imageHeaders?.call(url),
          cacheManager: config.imageCacheManager,
          fit: fit,
          memCacheWidth: memCacheWidth,
          filterQuality: filterQuality,
          fadeInDuration: Duration.zero,
          fadeOutDuration: Duration.zero,
          useOldImageOnUrlChange: true,
          placeholder: (context, _) => placeholder(context),
          errorWidget: (context, _, _) => error(context),
        );
      },
    );
  }

  static String _bustCdnCache(String url, int epoch) {
    if (epoch <= 0 || url.isEmpty) return url;
    final uri = Uri.tryParse(url);
    if (uri == null || !uri.hasScheme) return url;
    final params = Map<String, String>.of(uri.queryParameters);
    params['_t'] = '$epoch';
    return uri.replace(queryParameters: params).toString();
  }
}
