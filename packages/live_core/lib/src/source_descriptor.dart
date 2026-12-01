/// Source descriptor and metadata contracts for live platforms, IPTV sources
/// and plugins according to the NextGen Master Spec.
library;

import 'package:meta/meta.dart';

/// Region of the live source.
enum SourceRegion {
  /// Mainland China.
  domestic('domestic', '国内'),

  /// International (US/Europe/Global).
  international('international', '国际'),

  /// East Asia (Japan/South Korea/Taiwan/Hong Kong).
  eastAsia('eastAsia', '日韩'),

  /// Southeast Asia.
  southeastAsia('southeastAsia', '东南亚'),

  /// Other or global unclassified.
  other('other', '其他');

  new(this.code, this.label);

  /// Region code string.
  final String code;

  /// Chinese display label.
  final String label;
}

/// Category tags of the live source.
enum SourceCategory {
  /// Gaming and Esports.
  game('game', '游戏电竞'),

  /// Entertainment and variety shows.
  entertainment('entertainment', '泛娱乐'),

  /// Voice chat, radio, ASMR and audio streams.
  audio('audio', '语音电台'),

  /// Sports live and racing.
  sports('sports', '体育赛事'),

  /// Free Ad-supported Streaming TV / Public Broadcasting.
  fastTv('fastTv', '电视广播'),

  /// News and current affairs.
  news('news', '综合新闻'),

  /// Lifestyle, vlog and live e-commerce.
  lifestyle('lifestyle', '生活日常'),

  /// User-added private content, hidden until private mode is unlocked.
  privateContent('private', '私密内容');

  new(this.code, this.label);

  /// Category code string.
  final String code;

  /// Chinese display label.
  final String label;
}

/// Network proxy requirement mode of the source.
enum NetworkMode {
  /// Direct connection without proxy.
  direct('direct', '直连'),

  /// Proxy recommended for high bitrate or stability, but direct works.
  proxyRecommended('proxyRecommended', '建议代理'),

  /// Domestic direct connection blocked or severely throttled; proxy required.
  proxyRequired('proxyRequired', '需代理');

  new(this.code, this.label);

  /// Mode code string.
  final String code;

  /// Display label.
  final String label;

  /// Whether a proxy is strictly required.
  bool get isRequired => this == NetworkMode.proxyRequired;

  /// Whether a proxy is recommended or required.
  bool get usesProxy => this != NetworkMode.direct;
}

/// Availability and support status of the live platform / source.
enum SourceSupportStatus {
  /// Native or plugin extractor is ready for full playback.
  ready('ready', '已就绪'),

  /// Usable but may require proxy or experience intermittent instability.
  experimental('experimental', '实验性'),

  /// Metadata descriptor registered; waiting for Phase 2 QuickJS-NG plugin.
  pluginPending('pluginPending', '待接入'),

  /// Platform discontinued, shut down, or temporarily disabled.
  disabled('disabled', '已下线');

  new(this.code, this.label);

  /// Status code string.
  final String code;

  /// Chinese display label.
  final String label;

  /// Whether the source can be selected and played right now.
  bool get isPlayable => this == SourceSupportStatus.ready || this == SourceSupportStatus.experimental;
}

/// Metadata descriptor for a live platform, IPTV feed, or custom plugin.
@immutable
class SourceDescriptor {
  /// Creates a [SourceDescriptor].
  const new({
    required this.id,
    required this.name,
    required this.region,
    required this.categories,
    required this.networkMode,
    this.supportStatus = SourceSupportStatus.ready,
    this.isPrivate = false,
    this.isNative = false,
    this.websiteUrl,
    this.description,
    this.aliases = const [],
  });

  /// Generates a fallback descriptor when none is explicitly provided.
  factory fallback({
    required String id,
    required String name,
    SourceRegion region = SourceRegion.domestic,
    Set<SourceCategory> categories = const {SourceCategory.entertainment},
    NetworkMode networkMode = NetworkMode.direct,
    SourceSupportStatus supportStatus = SourceSupportStatus.ready,
    bool isPrivate = false,
  }) {
    return SourceDescriptor(
      id: id,
      name: name,
      region: region,
      categories: categories,
      networkMode: networkMode,
      supportStatus: supportStatus,
      isPrivate: isPrivate,
    );
  }

  /// Unique platform or source identifier (e.g. `bilibili`, `douyu`, `twitch`).
  final String id;

  /// Display name (e.g. `哔哩哔哩`, `斗鱼`, `Twitch`).
  final String name;

  /// Geographical origin of the source.
  final SourceRegion region;

  /// Multi-dimensional category classification tags.
  final Set<SourceCategory> categories;

  /// Network routing & proxy requirement.
  final NetworkMode networkMode;

  /// Availability and implementation support state.
  final SourceSupportStatus supportStatus;

  /// Whether this source is user-added private content.
  /// Private sources stay hidden until private mode is unlocked.
  final bool isPrivate;

  /// Whether this is a Core Native implemented source (vs Sandbox Plugin).
  final bool isNative;

  /// Official website URL.
  final String? websiteUrl;

  /// Brief description or technical notes.
  final String? description;

  /// Alias keywords and search shortcuts (including pinyin acronyms).
  final List<String> aliases;

  /// Whether this source matches the given search query [q]
  /// against id, name, aliases and pinyin acronyms.
  bool matchesQuery(String q) {
    final query = q.trim().toLowerCase();
    if (query.isEmpty) return true;
    if (id.toLowerCase().contains(query)) return true;
    if (name.toLowerCase().contains(query)) return true;
    for (final alias in aliases) {
      if (alias.toLowerCase().contains(query)) return true;
    }
    return false;
  }

  /// Creates a copy with specified fields replaced.
  SourceDescriptor copyWith({
    String? id,
    String? name,
    SourceRegion? region,
    Set<SourceCategory>? categories,
    NetworkMode? networkMode,
    SourceSupportStatus? supportStatus,
    bool? isPrivate,
    bool? isNative,
    String? websiteUrl,
    String? description,
    List<String>? aliases,
  }) {
    return SourceDescriptor(
      id: id ?? this.id,
      name: name ?? this.name,
      region: region ?? this.region,
      categories: categories ?? this.categories,
      networkMode: networkMode ?? this.networkMode,
      supportStatus: supportStatus ?? this.supportStatus,
      isPrivate: isPrivate ?? this.isPrivate,
      isNative: isNative ?? this.isNative,
      websiteUrl: websiteUrl ?? this.websiteUrl,
      description: description ?? this.description,
      aliases: aliases ?? this.aliases,
    );
  }

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is SourceDescriptor &&
          runtimeType == other.runtimeType &&
          id == other.id &&
          networkMode == other.networkMode &&
          supportStatus == other.supportStatus &&
          isPrivate == other.isPrivate;

  @override
  int get hashCode => Object.hash(id, networkMode, supportStatus, isPrivate);

  @override
  String toString() => 'SourceDescriptor($id, $name, $region, $networkMode, $supportStatus, private=$isPrivate)';
}
