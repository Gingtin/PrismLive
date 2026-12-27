/// Mirror domain models matching `prism-core-types` Rust ontology.
enum ContentDomainKind {
  travelOutdoor,
  musicPerformance,
  danceStage,
  gamingEsports,
  talkPodcast,
  liveTv,
  slowLive,
  custom,
}

enum AspectProfile { landscape16x9, portrait9x16, audioOnly, auto }

enum ContentRating { general, mature, nsfw }

/// Visual artwork preset rendered procedurally until live thumbnails load.
enum ArtworkScene {
  auroraMountain,
  verticalSilk,
  vinylSpotlight,
  esportsArena,
  alpineRail,
  privateVault,
}

const Set<String> _httpsUpgradableCoverHosts = {
  'i0.hdslb.com',
  'i1.hdslb.com',
  'i2.hdslb.com',
  'p1.music.126.net',
  'p2.music.126.net',
  'rpic.douyucdn.cn',
  'livepic.huya.com',
};

/// Normalizes cover/poster URLs returned by diverse live platforms
/// (including protocol-relative `//...`, `http://...`, and `https://...`),
/// upgrading known HTTPS-capable cover CDNs automatically.
String? normalizeCoverUrl(String? raw) {
  if (raw == null) return null;
  final trimmed = raw.trim();
  if (trimmed.isEmpty) return null;
  var normalized = trimmed.startsWith('//') ? 'https:$trimmed' : trimmed;
  if (!normalized.startsWith('https://') && !normalized.startsWith('http://')) {
    return null;
  }
  if (normalized.startsWith('http://')) {
    final uri = Uri.tryParse(normalized);
    if (uri != null &&
        _httpsUpgradableCoverHosts.contains(uri.host.toLowerCase())) {
      normalized = uri.replace(scheme: 'https').toString();
    }
  }
  return normalized;
}

/// Optional CDN hotlink/Referer headers for cover thumbnails returned by live sites.
Map<String, String>? coverHeadersFor(String platformId, String? url) {
  if (url == null || url.isEmpty) return null;
  final pid = platformId.toLowerCase();
  return switch (pid) {
    'niconico' => const {
      'Referer': 'https://live.nicovideo.jp/',
      'User-Agent':
          'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36',
    },
    'bilibili' => const {'Referer': 'https://live.bilibili.com/'},
    'douyu' => const {'Referer': 'https://www.douyu.com/'},
    'huya' => const {'Referer': 'https://www.huya.com/'},
    'douyin' => const {'Referer': 'https://live.douyin.com/'},
    _ => null,
  };
}

/// Formats raw viewer / online popularity integers into compact Chinese badges.
String formatViewerCount(int count) {
  if (count <= 0) return '';
  if (count >= 100000000) {
    return '${(count / 100000000).toStringAsFixed(1)}亿';
  }
  if (count >= 10000) {
    return '${(count / 10000).toStringAsFixed(1)}万';
  }
  return '$count';
}

/// Persisted user privacy/content filter policy (default: private space off, TV safe lock on).
class ContentFilterPolicy {
  const ContentFilterPolicy({
    this.allowMature = true,
    this.allowNsfw = false,
    this.blurNsfwThumbnails = true,
    this.tvSafeLock = true,
    this.allowUnsignedLocalPlugins = false,
  });

  final bool allowMature;
  final bool allowNsfw;
  final bool blurNsfwThumbnails;
  final bool tvSafeLock;
  final bool allowUnsignedLocalPlugins;

  bool allows(ContentRating rating, {required bool isTvMode}) {
    switch (rating) {
      case ContentRating.general:
        return true;
      case ContentRating.mature:
        return allowMature;
      case ContentRating.nsfw:
        if (isTvMode && tvSafeLock) return false;
        return allowNsfw;
    }
  }

  ContentFilterPolicy copyWith({
    bool? allowMature,
    bool? allowNsfw,
    bool? blurNsfwThumbnails,
    bool? tvSafeLock,
    bool? allowUnsignedLocalPlugins,
  }) {
    return ContentFilterPolicy(
      allowMature: allowMature ?? this.allowMature,
      allowNsfw: allowNsfw ?? this.allowNsfw,
      blurNsfwThumbnails: blurNsfwThumbnails ?? this.blurNsfwThumbnails,
      tvSafeLock: tvSafeLock ?? this.tvSafeLock,
      allowUnsignedLocalPlugins:
          allowUnsignedLocalPlugins ?? this.allowUnsignedLocalPlugins,
    );
  }
}

class SpaceItem {
  const SpaceItem({
    required this.id,
    required this.name,
    required this.subtitle,
    required this.domains,
    this.requiresNsfwOptIn = false,
    this.isCustom = false,
  });

  final String id;
  final String name;
  final String subtitle;
  final List<ContentDomainKind> domains;
  final bool requiresNsfwOptIn;
  final bool isCustom;
}

class LiveCardItem {
  const LiveCardItem({
    required this.platformId,
    required this.roomId,
    required this.title,
    required this.creatorName,
    required this.domain,
    required this.aspect,
    this.contentRating = ContentRating.general,
    this.isLive = true,
    this.viewerLabel = '',
    this.platformLabel = '',
    this.specBadge = '原画 60fps',
    this.accentColorValue = 0xFF38BDF8,
    this.streamUrl,
    this.coverUrl,
    this.customSpaceId,
    this.isFollowed = true,
    this.scene,
  });

  final String platformId;
  final String roomId;
  final String title;
  final String creatorName;
  final ContentDomainKind domain;
  final AspectProfile aspect;
  final ContentRating contentRating;
  final bool isLive;
  final String viewerLabel;
  final String platformLabel;
  final String specBadge;
  final int accentColorValue;
  final String? streamUrl;
  final String? coverUrl;
  final String? customSpaceId;
  final bool isFollowed;
  final ArtworkScene? scene;

  String get roomKey => '$platformId:$roomId';

  String get displayPlatform =>
      platformLabel.isNotEmpty ? platformLabel : platformId.toUpperCase();

  String? get resolvedCoverUrl => normalizeCoverUrl(coverUrl);

  ArtworkScene get resolvedScene {
    if (scene != null) return scene!;
    if (contentRating == ContentRating.nsfw) return ArtworkScene.privateVault;
    switch (domain) {
      case ContentDomainKind.travelOutdoor:
        return ArtworkScene.auroraMountain;
      case ContentDomainKind.danceStage:
        return ArtworkScene.verticalSilk;
      case ContentDomainKind.musicPerformance:
      case ContentDomainKind.talkPodcast:
        return ArtworkScene.vinylSpotlight;
      case ContentDomainKind.gamingEsports:
        return ArtworkScene.esportsArena;
      case ContentDomainKind.slowLive:
      case ContentDomainKind.liveTv:
        return ArtworkScene.alpineRail;
      case ContentDomainKind.custom:
        return aspect == AspectProfile.portrait9x16
            ? ArtworkScene.verticalSilk
            : ArtworkScene.auroraMountain;
    }
  }

  LiveCardItem copyWith({
    String? platformId,
    String? roomId,
    String? title,
    String? creatorName,
    ContentDomainKind? domain,
    AspectProfile? aspect,
    ContentRating? contentRating,
    bool? isLive,
    String? viewerLabel,
    String? platformLabel,
    String? specBadge,
    int? accentColorValue,
    String? streamUrl,
    String? coverUrl,
    String? customSpaceId,
    bool clearCustomSpaceId = false,
    bool? isFollowed,
    ArtworkScene? scene,
  }) {
    return LiveCardItem(
      platformId: platformId ?? this.platformId,
      roomId: roomId ?? this.roomId,
      title: title ?? this.title,
      creatorName: creatorName ?? this.creatorName,
      domain: domain ?? this.domain,
      aspect: aspect ?? this.aspect,
      contentRating: contentRating ?? this.contentRating,
      isLive: isLive ?? this.isLive,
      viewerLabel: viewerLabel ?? this.viewerLabel,
      platformLabel: platformLabel ?? this.platformLabel,
      specBadge: specBadge ?? this.specBadge,
      accentColorValue: accentColorValue ?? this.accentColorValue,
      streamUrl: streamUrl ?? this.streamUrl,
      coverUrl: coverUrl ?? this.coverUrl,
      customSpaceId: clearCustomSpaceId
          ? null
          : (customSpaceId ?? this.customSpaceId),
      isFollowed: isFollowed ?? this.isFollowed,
      scene: scene ?? this.scene,
    );
  }
}
