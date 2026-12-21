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

enum AspectProfile {
  landscape16x9,
  portrait9x16,
  audioOnly,
  auto,
}

enum ContentRating {
  general,
  mature,
  nsfw,
}

/// Persisted user privacy/content filter policy (default: NSFW off, TV safe lock on).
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
  });

  final String id;
  final String name;
  final String subtitle;
  final List<ContentDomainKind> domains;
  final bool requiresNsfwOptIn;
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
}
