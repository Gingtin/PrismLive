import 'dart:convert';
import 'dart:io';

import '../theme/prism_theme.dart';

/// Persisted danmaku rendering, speed, area, keyword filter, and SuperChat bar preferences.
class DanmakuPreferences {
  const DanmakuPreferences({
    this.fontSize = 15.0,
    this.opacity = 0.86,
    this.areaFraction = 0.5,
    this.scrollDurationSeconds = 8.2,
    this.blockedKeywords = const [],
    this.showSuperChatBar = true,
  });

  final double fontSize;
  final double opacity;
  final double areaFraction;
  final double scrollDurationSeconds;
  final List<String> blockedKeywords;
  final bool showSuperChatBar;

  DanmakuPreferences copyWith({
    double? fontSize,
    double? opacity,
    double? areaFraction,
    double? scrollDurationSeconds,
    List<String>? blockedKeywords,
    bool? showSuperChatBar,
  }) {
    return DanmakuPreferences(
      fontSize: (fontSize ?? this.fontSize).clamp(11.0, 26.0),
      opacity: (opacity ?? this.opacity).clamp(0.15, 1.0),
      areaFraction: (areaFraction ?? this.areaFraction).clamp(0.25, 1.0),
      scrollDurationSeconds:
          (scrollDurationSeconds ?? this.scrollDurationSeconds).clamp(
            4.0,
            15.0,
          ),
      blockedKeywords: blockedKeywords ?? this.blockedKeywords,
      showSuperChatBar: showSuperChatBar ?? this.showSuperChatBar,
    );
  }

  bool matchesBlockedKeyword(String text) {
    if (blockedKeywords.isEmpty) return false;
    final low = text.toLowerCase();
    for (final kw in blockedKeywords) {
      final t = kw.trim().toLowerCase();
      if (t.isNotEmpty && low.contains(t)) return true;
    }
    return false;
  }

  Map<String, Object?> toJson() => {
    'fontSize': fontSize,
    'opacity': opacity,
    'areaFraction': areaFraction,
    'scrollDurationSeconds': scrollDurationSeconds,
    'blockedKeywords': blockedKeywords,
    'showSuperChatBar': showSuperChatBar,
  };

  factory DanmakuPreferences.fromJson(Map<String, Object?> json) {
    final rawBlocked = json['blockedKeywords'];
    final blocked = rawBlocked is List
        ? rawBlocked
              .map((e) => e?.toString().trim() ?? '')
              .where((s) => s.isNotEmpty)
              .toList()
        : const <String>[];
    return DanmakuPreferences(
      fontSize: ((json['fontSize'] as num?)?.toDouble() ?? 15.0).clamp(
        11.0,
        26.0,
      ),
      opacity: ((json['opacity'] as num?)?.toDouble() ?? 0.86).clamp(0.15, 1.0),
      areaFraction: ((json['areaFraction'] as num?)?.toDouble() ?? 0.5).clamp(
        0.25,
        1.0,
      ),
      scrollDurationSeconds:
          ((json['scrollDurationSeconds'] as num?)?.toDouble() ?? 8.2).clamp(
            4.0,
            15.0,
          ),
      blockedKeywords: blocked,
      showSuperChatBar: json['showSuperChatBar'] != false,
    );
  }
}

/// Lightweight persisted slot entry inside a saved MultiView director preset.
class MultiViewSlotPreset {
  const MultiViewSlotPreset({
    required this.platformId,
    required this.roomId,
    required this.title,
    required this.creatorName,
    this.coverUrl,
    this.streamUrl,
  });

  final String platformId;
  final String roomId;
  final String title;
  final String creatorName;
  final String? coverUrl;
  final String? streamUrl;

  Map<String, Object?> toJson() => {
    'platformId': platformId,
    'roomId': roomId,
    'title': title,
    'creatorName': creatorName,
    if (coverUrl != null) 'coverUrl': coverUrl,
    if (streamUrl != null) 'streamUrl': streamUrl,
  };

  factory MultiViewSlotPreset.fromJson(Map<String, Object?> json) {
    return MultiViewSlotPreset(
      platformId: json['platformId']?.toString() ?? 'bilibili',
      roomId: json['roomId']?.toString() ?? '',
      title: json['title']?.toString() ?? '',
      creatorName: json['creatorName']?.toString() ?? '',
      coverUrl: json['coverUrl']?.toString(),
      streamUrl: json['streamUrl']?.toString(),
    );
  }
}

/// Named MultiView director preset persisted in `prism_ui_prefs.json`.
class MultiViewPreset {
  const MultiViewPreset({
    required this.name,
    required this.slots,
    this.quadGrid = false,
  });

  final String name;
  final List<MultiViewSlotPreset> slots;
  final bool quadGrid;

  Map<String, Object?> toJson() => {
    'name': name,
    'quadGrid': quadGrid,
    'slots': slots.map((s) => s.toJson()).toList(),
  };

  factory MultiViewPreset.fromJson(Map<String, Object?> json) {
    final rawSlots = json['slots'];
    final slots = rawSlots is List
        ? rawSlots
              .whereType<Map>()
              .map(
                (m) => MultiViewSlotPreset.fromJson(
                  m.map((k, v) => MapEntry(k.toString(), v)),
                ),
              )
              .where((s) => s.roomId.isNotEmpty)
              .toList()
        : const <MultiViewSlotPreset>[];
    return MultiViewPreset(
      name: json['name']?.toString() ?? '默认导播台',
      quadGrid: json['quadGrid'] == true,
      slots: slots,
    );
  }
}

/// Persisted live danmaku/chat/SuperChat translation preferences.
///
/// NOTE: `cloudApiKey` is stored locally in `prism_ui_prefs.json` and is
/// strictly stripped by [toPortableJson] when exporting backup bundles.
class TranslationPreferences {
  const TranslationPreferences({
    this.enabled = false,
    this.engine = 'auto',
    this.displayMode = 'bilingual',
    this.sourceLang = 'auto',
    this.targetLang = 'zh',
    this.targetOnTop = true,
    this.cloudPreset = 'deepseek',
    this.cloudEndpoint = 'https://api.deepseek.com/v1/chat/completions',
    this.cloudModel = 'deepseek-chat',
    this.cloudApiKey = '',
  });

  final bool enabled;
  final String engine;
  final String displayMode;
  final String sourceLang;
  final String targetLang;
  final bool targetOnTop;
  final String cloudPreset;
  final String cloudEndpoint;
  final String cloudModel;
  final String cloudApiKey;

  TranslationPreferences copyWith({
    bool? enabled,
    String? engine,
    String? displayMode,
    String? sourceLang,
    String? targetLang,
    bool? targetOnTop,
    String? cloudPreset,
    String? cloudEndpoint,
    String? cloudModel,
    String? cloudApiKey,
  }) {
    return TranslationPreferences(
      enabled: enabled ?? this.enabled,
      engine: engine ?? this.engine,
      displayMode: displayMode ?? this.displayMode,
      sourceLang: sourceLang ?? this.sourceLang,
      targetLang: targetLang ?? this.targetLang,
      targetOnTop: targetOnTop ?? this.targetOnTop,
      cloudPreset: cloudPreset ?? this.cloudPreset,
      cloudEndpoint: cloudEndpoint ?? this.cloudEndpoint,
      cloudModel: cloudModel ?? this.cloudModel,
      cloudApiKey: cloudApiKey ?? this.cloudApiKey,
    );
  }

  Map<String, Object?> toJson() => {
    'enabled': enabled,
    'engine': engine,
    'displayMode': displayMode,
    'sourceLang': sourceLang,
    'targetLang': targetLang,
    'targetOnTop': targetOnTop,
    'cloudPreset': cloudPreset,
    'cloudEndpoint': cloudEndpoint,
    'cloudModel': cloudModel,
    'cloudApiKey': cloudApiKey,
  };

  /// Portable export map omitting sensitive credentials (`cloudApiKey`).
  Map<String, Object?> toPortableJson() => {
    'enabled': enabled,
    'engine': engine,
    'displayMode': displayMode,
    'sourceLang': sourceLang,
    'targetLang': targetLang,
    'targetOnTop': targetOnTop,
    'cloudPreset': cloudPreset,
    'cloudEndpoint': cloudEndpoint,
    'cloudModel': cloudModel,
  };

  factory TranslationPreferences.fromJson(Map<String, Object?> json) {
    final rawEngine = json['engine']?.toString() ?? 'auto';
    final engine =
        const {'auto', 'offline_mlkit', 'cloud_byok'}.contains(rawEngine)
        ? rawEngine
        : 'auto';
    final rawDisplay = json['displayMode']?.toString() ?? 'bilingual';
    final displayMode = const {'bilingual', 'target_only'}.contains(rawDisplay)
        ? rawDisplay
        : 'bilingual';
    final rawPreset = json['cloudPreset']?.toString() ?? 'deepseek';
    final cloudPreset =
        const {'deepseek', 'openai', 'deepl', 'local_llama'}.contains(rawPreset)
        ? rawPreset
        : 'deepseek';
    return TranslationPreferences(
      enabled: json['enabled'] == true,
      engine: engine,
      displayMode: displayMode,
      sourceLang: json['sourceLang']?.toString() ?? 'auto',
      targetLang: json['targetLang']?.toString() ?? 'zh',
      targetOnTop: json['targetOnTop'] != false,
      cloudPreset: cloudPreset,
      cloudEndpoint:
          json['cloudEndpoint']?.toString() ??
          'https://api.deepseek.com/v1/chat/completions',
      cloudModel: json['cloudModel']?.toString() ?? 'deepseek-chat',
      cloudApiKey: json['cloudApiKey']?.toString() ?? '',
    );
  }
}

/// Persisted UI, playback, danmaku, translation, proxy routing, IPTV favorites, and MultiView presets.
class PrismUiPreferences {
  const PrismUiPreferences({
    this.aesthetic = PrismAesthetic.obsidianCinema,
    this.proxyPreset = 'transparent',
    this.proxyRoutingMode = 'smart_split',
    this.customProxyUrl = '',
    this.lastSubscriptionUrl = '',
    this.isTvMode = false,
    this.preferHardwareDecode = true,
    this.defaultBufferProfile = 'balanced',
    this.danmaku = const DanmakuPreferences(),
    this.translation = const TranslationPreferences(),
    this.favoriteIptvUrls = const [],
    this.multiViewPresets = const [],
  });

  final PrismAesthetic aesthetic;
  final String proxyPreset;
  final String proxyRoutingMode;
  final String customProxyUrl;
  final String lastSubscriptionUrl;
  final bool isTvMode;
  final bool preferHardwareDecode;
  final String defaultBufferProfile;
  final DanmakuPreferences danmaku;
  final TranslationPreferences translation;
  final List<String> favoriteIptvUrls;
  final List<MultiViewPreset> multiViewPresets;

  static const String _fileName = 'prism_ui_prefs.json';

  PrismUiPreferences copyWith({
    PrismAesthetic? aesthetic,
    String? proxyPreset,
    String? proxyRoutingMode,
    String? customProxyUrl,
    String? lastSubscriptionUrl,
    bool? isTvMode,
    bool? preferHardwareDecode,
    String? defaultBufferProfile,
    DanmakuPreferences? danmaku,
    TranslationPreferences? translation,
    List<String>? favoriteIptvUrls,
    List<MultiViewPreset>? multiViewPresets,
  }) {
    return PrismUiPreferences(
      aesthetic: aesthetic ?? this.aesthetic,
      proxyPreset: proxyPreset ?? this.proxyPreset,
      proxyRoutingMode: proxyRoutingMode ?? this.proxyRoutingMode,
      customProxyUrl: customProxyUrl ?? this.customProxyUrl,
      lastSubscriptionUrl: lastSubscriptionUrl ?? this.lastSubscriptionUrl,
      isTvMode: isTvMode ?? this.isTvMode,
      preferHardwareDecode: preferHardwareDecode ?? this.preferHardwareDecode,
      defaultBufferProfile: defaultBufferProfile ?? this.defaultBufferProfile,
      danmaku: danmaku ?? this.danmaku,
      translation: translation ?? this.translation,
      favoriteIptvUrls: favoriteIptvUrls ?? this.favoriteIptvUrls,
      multiViewPresets: multiViewPresets ?? this.multiViewPresets,
    );
  }

  /// Resolves the effective proxy URL passed into Rust `setProxy`.
  String? effectiveProxyUrl() {
    if (proxyPreset == 'direct') return null;
    final custom = customProxyUrl.trim();
    if (custom.isNotEmpty) return custom;
    if (proxyPreset == 'system') {
      final env = Platform.environment;
      final candidate =
          env['HTTPS_PROXY'] ??
          env['https_proxy'] ??
          env['HTTP_PROXY'] ??
          env['http_proxy'] ??
          env['ALL_PROXY'];
      final trimmed = candidate?.trim();
      if (trimmed != null && trimmed.isNotEmpty) {
        return trimmed;
      }
    }
    return null;
  }

  /// True when the `system` preset is selected but no OS proxy env var is present.
  bool get isSystemProxyMissingEnv =>
      proxyPreset == 'system' &&
      customProxyUrl.trim().isEmpty &&
      effectiveProxyUrl() == null;

  Map<String, Object?> toJson() => {
    'aesthetic': aesthetic.name,
    'proxyPreset': proxyPreset,
    'proxyRoutingMode': proxyRoutingMode,
    'customProxyUrl': customProxyUrl,
    'lastSubscriptionUrl': lastSubscriptionUrl,
    'isTvMode': isTvMode,
    'preferHardwareDecode': preferHardwareDecode,
    'defaultBufferProfile': defaultBufferProfile,
    'danmaku': danmaku.toJson(),
    'translation': translation.toJson(),
    'favoriteIptvUrls': favoriteIptvUrls,
    'multiViewPresets': multiViewPresets.map((p) => p.toJson()).toList(),
  };

  /// Local disk JSON representation that keeps `lastSubscriptionUrl` while
  /// omitting sensitive credentials (`cloudApiKey`) when `stripSecrets` is true.
  Map<String, Object?> toDiskJson({bool stripSecrets = false}) => {
    'aesthetic': aesthetic.name,
    'proxyPreset': proxyPreset,
    'proxyRoutingMode': proxyRoutingMode,
    'customProxyUrl': customProxyUrl,
    'lastSubscriptionUrl': lastSubscriptionUrl,
    'isTvMode': isTvMode,
    'preferHardwareDecode': preferHardwareDecode,
    'defaultBufferProfile': defaultBufferProfile,
    'danmaku': danmaku.toJson(),
    'translation': stripSecrets
        ? translation.toPortableJson()
        : translation.toJson(),
    'favoriteIptvUrls': favoriteIptvUrls,
    'multiViewPresets': multiViewPresets.map((p) => p.toJson()).toList(),
  };

  /// Export-safe JSON representation omitting secrets such as `cloudApiKey`.
  Map<String, Object?> toPortableBackupJson() => {
    'aesthetic': aesthetic.name,
    'proxyPreset': proxyPreset,
    'proxyRoutingMode': proxyRoutingMode,
    'customProxyUrl': customProxyUrl,
    'isTvMode': isTvMode,
    'preferHardwareDecode': preferHardwareDecode,
    'defaultBufferProfile': defaultBufferProfile,
    'danmaku': danmaku.toJson(),
    'translation': translation.toPortableJson(),
    'favoriteIptvUrls': favoriteIptvUrls,
    'multiViewPresets': multiViewPresets.map((p) => p.toJson()).toList(),
  };

  factory PrismUiPreferences.fromJson(Map<String, Object?> json) {
    final rawAesthetic = json['aesthetic']?.toString();
    final aesthetic = PrismAesthetic.values.firstWhere(
      (a) => a.name == rawAesthetic,
      orElse: () => PrismAesthetic.obsidianCinema,
    );
    final rawPreset = json['proxyPreset']?.toString() ?? 'transparent';
    final proxyPreset =
        const {'transparent', 'system', 'direct'}.contains(rawPreset)
        ? rawPreset
        : 'transparent';
    final rawRouting = json['proxyRoutingMode']?.toString() ?? 'smart_split';
    final proxyRoutingMode =
        const {'smart_split', 'global_proxy', 'direct'}.contains(rawRouting)
        ? rawRouting
        : 'smart_split';
    final customProxyUrl = json['customProxyUrl']?.toString() ?? '';
    final lastSubscriptionUrl = json['lastSubscriptionUrl']?.toString() ?? '';
    final isTvMode = json['isTvMode'] == true;
    final preferHw = json['preferHardwareDecode'] != false;
    final rawBuf = json['defaultBufferProfile']?.toString() ?? 'balanced';
    final bufProfile =
        const {
          'ultraLow',
          'lowLatency',
          'balanced',
          'antiStall',
        }.contains(rawBuf)
        ? rawBuf
        : 'balanced';
    final rawDanmaku = json['danmaku'];
    final danmaku = rawDanmaku is Map
        ? DanmakuPreferences.fromJson(
            rawDanmaku.map((k, v) => MapEntry(k.toString(), v)),
          )
        : const DanmakuPreferences();
    final rawTrans = json['translation'];
    final translation = rawTrans is Map
        ? TranslationPreferences.fromJson(
            rawTrans.map((k, v) => MapEntry(k.toString(), v)),
          )
        : const TranslationPreferences();
    final rawFavs = json['favoriteIptvUrls'];
    final favs = rawFavs is List
        ? rawFavs
              .map((e) => e?.toString().trim() ?? '')
              .where((s) => s.isNotEmpty)
              .toSet()
              .toList()
        : const <String>[];
    final rawPresets = json['multiViewPresets'];
    final presets = rawPresets is List
        ? rawPresets
              .whereType<Map>()
              .map(
                (m) => MultiViewPreset.fromJson(
                  m.map((k, v) => MapEntry(k.toString(), v)),
                ),
              )
              .toList()
        : const <MultiViewPreset>[];
    return PrismUiPreferences(
      aesthetic: aesthetic,
      proxyPreset: proxyPreset,
      proxyRoutingMode: proxyRoutingMode,
      customProxyUrl: customProxyUrl,
      lastSubscriptionUrl: lastSubscriptionUrl,
      isTvMode: isTvMode,
      preferHardwareDecode: preferHw,
      defaultBufferProfile: bufProfile,
      danmaku: danmaku,
      translation: translation,
      favoriteIptvUrls: favs,
      multiViewPresets: presets,
    );
  }

  static Future<PrismUiPreferences> load(String? appFilesDir) async {
    if (appFilesDir == null || appFilesDir.trim().isEmpty) {
      return const PrismUiPreferences();
    }
    final file = File('$appFilesDir${Platform.pathSeparator}$_fileName');
    try {
      if (!await file.exists()) return const PrismUiPreferences();
      final text = await file.readAsString();
      final decoded = jsonDecode(text);
      if (decoded is Map) {
        return PrismUiPreferences.fromJson(
          decoded.map((k, v) => MapEntry(k.toString(), v)),
        );
      }
    } on Object {
      // Fall back to defaults if prefs file is corrupted or unreadable.
    }
    return const PrismUiPreferences();
  }

  Future<void> save(String? appFilesDir, {bool stripSecrets = false}) async {
    if (appFilesDir == null || appFilesDir.trim().isEmpty) return;
    final dir = Directory(appFilesDir);
    if (!await dir.exists()) {
      await dir.create(recursive: true);
    }
    final targetPath = '$appFilesDir${Platform.pathSeparator}$_fileName';
    final tmpFile = File('$targetPath.tmp');
    final payload = jsonEncode(toDiskJson(stripSecrets: stripSecrets));
    await tmpFile.writeAsString(payload, flush: true);
    final targetFile = File(targetPath);
    try {
      if (await targetFile.exists()) {
        await targetFile.delete();
      }
      await tmpFile.rename(targetPath);
    } on Object {
      await tmpFile.copy(targetPath);
      if (await tmpFile.exists()) {
        await tmpFile.delete();
      }
    }
  }
}
