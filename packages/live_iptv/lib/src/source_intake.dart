import 'dart:convert';

import 'package:live_iptv/src/model.dart';
import 'package:live_iptv/src/playlist/m3u_parser.dart';
import 'package:live_iptv/src/playlist/smart_extractor.dart';
import 'package:live_iptv/src/playlist/txt_parser.dart';
import 'package:meta/meta.dart';

/// Detected kind of user-pasted or shared IPTV/live source input.
enum SourceIntakeKind {
  /// Xtream Codes account credentials or `get.php` URL.
  xtreamCodes,

  /// TVBox /影视仓 JSON containing a `lives` array.
  tvboxLives,

  /// Remote subscription URL(s) (`.m3u`, `.m3u8`, `.txt`, GitHub raw/blob, etc.).
  subscriptionUrls,

  /// Inline M3U / M3U Plus playlist text.
  m3uPlaylist,

  /// Inline `#genre#` TXT playlist text.
  txtPlaylist,

  /// Unstructured clipboard lines (`名称,URL`, `名称::URL`, multi-line `#` URLs).
  mixedLines,

  /// Single direct stream URL.
  singleStream,

  /// Nothing recognizable found.
  unknown,
}

/// Xtream Codes server credentials capable of deriving both M3U Plus playlist and XMLTV EPG URLs.
@immutable
final class XtreamCredentials {
  /// Creates Xtream Codes credentials.
  const new({required this.serverUrl, required this.username, required this.password, this.output = 'ts'});

  /// Base server URL (e.g. `http://provider.example.com:8080`).
  final String serverUrl;

  /// Account username.
  final String username;

  /// Account password.
  final String password;

  /// Preferred stream output format (`ts` or `m3u8`).
  final String output;

  /// Parses an Xtream Codes `get.php?username=...&password=...` URL if matched.
  static XtreamCredentials? tryParseUrl(String rawUrl) {
    final uri = Uri.tryParse(rawUrl.trim());
    if (uri == null || (uri.scheme != 'http' && uri.scheme != 'https')) return null;
    if (!uri.path.toLowerCase().endsWith('/get.php') && uri.path.toLowerCase() != 'get.php') {
      return null;
    }
    final user = uri.queryParameters['username']?.trim() ?? '';
    final pass = uri.queryParameters['password']?.trim() ?? '';
    if (user.isEmpty || pass.isEmpty) return null;
    final out = uri.queryParameters['output']?.trim();
    final base = Uri(scheme: uri.scheme, host: uri.host, port: uri.hasPort ? uri.port : null).toString();
    return XtreamCredentials(
      serverUrl: base,
      username: user,
      password: pass,
      output: (out == null || out.isEmpty) ? 'ts' : out,
    );
  }

  /// Derives the M3U Plus subscription URL.
  String toPlaylistUrl() {
    final base = _stripTrailingSlash(serverUrl);
    return '$base/get.php?username=${Uri.encodeQueryComponent(username)}'
        '&password=${Uri.encodeQueryComponent(password)}'
        '&type=m3u_plus&output=${Uri.encodeQueryComponent(output)}';
  }

  /// Derives the matching XMLTV EPG programme guide URL.
  String toEpgUrl() {
    final base = _stripTrailingSlash(serverUrl);
    return '$base/xmltv.php?username=${Uri.encodeQueryComponent(username)}'
        '&password=${Uri.encodeQueryComponent(password)}';
  }

  static String _stripTrailingSlash(String url) => url.trim().replaceFirst(RegExp(r'/+$'), '');
}

/// One candidate stream line belonging to an aggregated channel.
@immutable
final class AggregatedStreamLine {
  /// Creates a stream line.
  const new({required this.url, this.label, this.headers = const {}, this.isIpv6 = false, this.isMulticast = false});

  /// Playback URL (after optional UDPXY rewrite).
  final String url;

  /// Optional line label (e.g. `高清`, `IPv6`, `备用`).
  final String? label;

  /// Optional per-line HTTP headers (Referer, User-Agent, etc.).
  final Map<String, String> headers;

  /// Whether the host is a literal IPv6 address.
  final bool isIpv6;

  /// Whether the URL uses multicast (`rtp://` or `udp://`).
  final bool isMulticast;
}

/// A channel whose duplicate/noisy entries across sources have been merged into multi-line backups.
@immutable
final class AggregatedChannel {
  /// Creates an aggregated channel.
  const new({
    required this.normalizedKey,
    required this.displayName,
    required this.group,
    required this.lines,
    this.logo,
    this.tvgId,
  });

  /// Canonical deduplication key (e.g. `cctv1`, `湖南卫视`).
  final String normalizedKey;

  /// Clean user-facing display name.
  final String displayName;

  /// Group/category name.
  final String group;

  /// Deduplicated and priority-ordered backup stream lines.
  final List<AggregatedStreamLine> lines;

  /// Optional channel logo URL.
  final String? logo;

  /// Optional EPG `tvg-id`.
  final String? tvgId;
}

/// Dry-run preview produced before committing any imported source into `IptvLibrary`.
@immutable
final class SourceIntakePreview {
  /// Creates a preview summary.
  const new({
    required this.kind,
    this.subscriptionUrls = const [],
    this.epgUrls = const [],
    this.channels = const [],
    this.rawEntryCount = 0,
    this.deduplicatedChannelCount = 0,
    this.multicastLineCount = 0,
    this.ipv6LineCount = 0,
    this.customHeaderLineCount = 0,
    this.xtream,
  });

  /// Automatically detected input type.
  final SourceIntakeKind kind;

  /// Normalized remote subscription URLs to fetch (GitHub blob -> raw already applied).
  final List<String> subscriptionUrls;

  /// Auto-discovered EPG guide URLs (e.g. from Xtream Codes or TVBox JSON).
  final List<String> epgUrls;

  /// Inline parsed and deduplicated channels with merged backup lines.
  final List<AggregatedChannel> channels;

  /// Total raw entries before channel folding.
  final int rawEntryCount;

  /// Number of unique channels after folding noisy duplicates.
  final int deduplicatedChannelCount;

  /// Count of `rtp://` / `udp://` multicast lines (signals UI to suggest UDPXY gateway).
  final int multicastLineCount;

  /// Count of literal IPv6 stream lines (signals UI when host lacks IPv6).
  final int ipv6LineCount;

  /// Count of lines carrying custom anti-hotlink headers (`Referer`/`User-Agent`/etc.).
  final int customHeaderLineCount;

  /// Parsed Xtream Codes credentials, when applicable.
  final XtreamCredentials? xtream;

  /// Whether anything actionable was extracted.
  bool get isEmpty => subscriptionUrls.isEmpty && channels.isEmpty;

  /// Serializes deduplicated inline [channels] (with UDPXY rewrites and
  /// anti-hotlink headers preserved) into a standard `#EXTM3U` playlist string
  /// ready for `IptvImporter.importPlaylistText`.
  String toM3u() {
    if (channels.isEmpty) return '';
    final buffer = StringBuffer('#EXTM3U\n');
    for (final channel in channels) {
      for (final line in channel.lines) {
        final attrs = <String>[];
        if (channel.tvgId != null && channel.tvgId!.isNotEmpty) {
          attrs.add('tvg-id="${_escapeM3uAttr(channel.tvgId!)}"');
        }
        if (channel.logo != null && channel.logo!.isNotEmpty) {
          attrs.add('tvg-logo="${_escapeM3uAttr(channel.logo!)}"');
        }
        if (channel.group.isNotEmpty) {
          attrs.add('group-title="${_escapeM3uAttr(channel.group)}"');
        }
        final attrStr = attrs.isEmpty ? '' : ' ${attrs.join(' ')}';
        final label = (line.label != null && line.label!.isNotEmpty)
            ? '${channel.displayName} (${line.label})'
            : channel.displayName;
        buffer.writeln('#EXTINF:-1$attrStr,$label');
        for (final entry in line.headers.entries) {
          final key = entry.key.trim().toLowerCase();
          final val = entry.value.trim();
          if (val.isEmpty) continue;
          if (key == 'user-agent') {
            buffer.writeln('#EXTVLCOPT:http-user-agent=$val');
          } else if (key == 'referer' || key == 'referrer') {
            buffer.writeln('#EXTVLCOPT:http-referrer=$val');
          }
        }
        final extraHeaders = <String, String>{
          for (final entry in line.headers.entries)
            if (entry.value.trim().isNotEmpty &&
                entry.key.trim().toLowerCase() != 'user-agent' &&
                entry.key.trim().toLowerCase() != 'referer' &&
                entry.key.trim().toLowerCase() != 'referrer')
              entry.key.trim(): entry.value.trim(),
        };
        if (extraHeaders.isNotEmpty) {
          buffer.writeln('#EXTHTTP:${jsonEncode(extraHeaders)}');
        }
        buffer.writeln(line.url);
      }
    }
    return buffer.toString();
  }

  static String _escapeM3uAttr(String value) => value.replaceAll('"', "'");
}

/// Universal source intake, URL normalization, UDPXY multicast rewriting, and
/// multi-line channel deduplication engine for PrismLive IPTV & custom sources.
abstract final class SourceIntakeEngine {
  static final RegExp _githubBlob = RegExp(r'^https?://github\.com/([^/]+)/([^/]+)/blob/(.+)$', caseSensitive: false);
  static final RegExp _giteeBlob = RegExp(r'^https?://gitee\.com/([^/]+)/([^/]+)/blob/(.+)$', caseSensitive: false);
  static final RegExp _gitlabBlob = RegExp(r'^https?://gitlab\.com/([^/]+)/([^/]+)/-/blob/(.+)$', caseSensitive: false);
  static final RegExp _cctvPattern = RegExp(r'^cctv[\s\-_]*0*(\d+(?:\+|k)?|[48]k)\b', caseSensitive: false);
  static final RegExp _bracketTags = RegExp(r'[\[\(（【][^\]\)）】]{1,24}[\]\)）】]');
  static final RegExp _qualityNoise = RegExp(
    r'(?:超高清|超清|高清|标清|蓝光|原画|高码|流畅|测试|备用|主线|线路\d*|fhd|uhd|4k|8k|2k|hd|sd|1080p|720p|50fps|60fps|hevc|h265|h264|ipv6|ipv4)',
    caseSensitive: false,
  );
  static final RegExp _multicastScheme = RegExp(r'^(rtp|udp)://@?(.+)$', caseSensitive: false);
  static final RegExp _ipv6Host = RegExp(r'^https?://\[[0-9a-fA-F:]+\]');
  static final RegExp _multiUrlSplit = RegExp('#(?=(?:https?|rtmps?|rtsps?|rtp|udp|srt|mms)://)', caseSensitive: false);

  /// Rewrites web viewer URLs (GitHub/Gitee/GitLab `blob` links) into direct raw URLs,
  /// and optionally prepends a GitHub mirror prefix (e.g. `https://ghfast.top/`).
  static String normalizeSubscriptionUrl(String rawUrl, {String? githubMirrorPrefix}) {
    var normalized = rawUrl.trim();
    if (_githubBlob.firstMatch(normalized) case final match?) {
      normalized = 'https://raw.githubusercontent.com/${match.group(1)}/${match.group(2)}/${match.group(3)}';
    } else if (_giteeBlob.firstMatch(normalized) case final match?) {
      normalized = 'https://gitee.com/${match.group(1)}/${match.group(2)}/raw/${match.group(3)}';
    } else if (_gitlabBlob.firstMatch(normalized) case final match?) {
      normalized = 'https://gitlab.com/${match.group(1)}/${match.group(2)}/-/raw/${match.group(3)}';
    }

    final mirror = githubMirrorPrefix?.trim() ?? '';
    if (mirror.isNotEmpty &&
        (normalized.startsWith('https://raw.githubusercontent.com/') || normalized.startsWith('https://github.com/'))) {
      final prefix = mirror.endsWith('/') ? mirror : '$mirror/';
      return '$prefix$normalized';
    }
    return normalized;
  }

  /// Rewrites a multicast URL (`rtp://239.x.x.x:port` or `udp://@239.x.x.x:port`)
  /// using a local router/Raspberry Pi UDPXY/msd_lite gateway (e.g. `http://192.168.5.2:4022`).
  ///
  /// Non-multicast URLs or empty [udpxyGateway] are returned unchanged.
  static String rewriteMulticastWithUdpxy(String url, {String? udpxyGateway}) {
    final trimmedUrl = url.trim();
    final gateway = udpxyGateway?.trim().replaceFirst(RegExp(r'/+$'), '') ?? '';
    if (gateway.isEmpty) return trimmedUrl;

    final match = _multicastScheme.firstMatch(trimmedUrl);
    if (match == null) return trimmedUrl;

    final proto = match.group(1)!.toLowerCase();
    final target = match.group(2)!.trim();
    if (target.isEmpty) return trimmedUrl;
    return '$gateway/$proto/$target';
  }

  /// Whether [url] is a literal IPv6 URL (`http://[2409:...]/...`).
  static bool isIpv6Url(String url) => _ipv6Host.hasMatch(url.trim());

  /// Whether [url] is a multicast stream (`rtp://` or `udp://`).
  static bool isMulticastUrl(String url) => _multicastScheme.hasMatch(url.trim());

  /// Computes a canonical channel deduplication key by stripping quality tags,
  /// bracketed annotations, whitespace, and normalizing CCTV numbering.
  static String normalizeChannelKey(String name) {
    var cleaned = name.trim();
    if (cleaned.isEmpty) return '';
    cleaned = cleaned.replaceAll(_bracketTags, ' ').trim();
    // Match CCTV numbering before stripping 4K/8K so CCTV-4K stays distinct from CCTV-4.
    final cctvPrefix = _cctvPattern.firstMatch(cleaned);
    if (cctvPrefix != null) {
      return 'cctv${cctvPrefix.group(1)!.toLowerCase()}';
    }
    cleaned = cleaned.replaceAll(_qualityNoise, ' ');
    cleaned = cleaned.replaceAll(RegExp(r'[\s\-_·•|]+'), '').toLowerCase();

    if (_cctvPattern.firstMatch(cleaned) case final match?) {
      return 'cctv${match.group(1)!.toLowerCase()}';
    }
    return cleaned;
  }

  /// Inspects arbitrary user-pasted text (URL, M3U, TXT, TVBox JSON, Xtream URL,
  /// or messy clipboard list) and builds a structured [SourceIntakePreview].
  static SourceIntakePreview inspect(
    String input, {
    String? udpxyGateway,
    String? githubMirrorPrefix,
    bool preferIpv6 = false,
  }) {
    final trimmed = _stripBom(input).trim();
    if (trimmed.isEmpty) {
      return const SourceIntakePreview(kind: SourceIntakeKind.unknown);
    }

    // 1. Xtream Codes get.php URL
    if (XtreamCredentials.tryParseUrl(trimmed) case final xtream?) {
      return SourceIntakePreview(
        kind: SourceIntakeKind.xtreamCodes,
        subscriptionUrls: [xtream.toPlaylistUrl()],
        epgUrls: [xtream.toEpgUrl()],
        xtream: xtream,
      );
    }

    // 2. TVBox / 影视仓 JSON (`lives` array)
    if (trimmed.startsWith('{') && trimmed.endsWith('}')) {
      final tvbox = _tryParseTvboxJson(trimmed, githubMirrorPrefix: githubMirrorPrefix);
      if (tvbox != null) return tvbox;
    }

    // 3. Inline M3U / M3U Plus playlist
    if (trimmed.contains('#EXTM3U') || trimmed.contains('#EXTINF:')) {
      final parsed = const M3uParser().parse(trimmed);
      return _buildPreviewFromEntries(
        SourceIntakeKind.m3uPlaylist,
        parsed.entries,
        udpxyGateway: udpxyGateway,
        preferIpv6: preferIpv6,
      );
    }

    // 4. Inline `#genre#` TXT playlist
    if (trimmed.contains('#genre#')) {
      final parsed = const TxtParser().parse(trimmed);
      return _buildPreviewFromEntries(
        SourceIntakeKind.txtPlaylist,
        parsed.entries,
        udpxyGateway: udpxyGateway,
        preferIpv6: preferIpv6,
      );
    }

    // 5. Single URL: subscription vs direct stream
    if (!trimmed.contains('\n') && Uri.tryParse(trimmed)?.hasScheme == true) {
      final normalized = normalizeSubscriptionUrl(trimmed, githubMirrorPrefix: githubMirrorPrefix);
      if (_looksLikeSubscriptionUrl(normalized)) {
        return SourceIntakePreview(kind: SourceIntakeKind.subscriptionUrls, subscriptionUrls: [normalized]);
      }
      final rewritten = rewriteMulticastWithUdpxy(normalized, udpxyGateway: udpxyGateway);
      final single = IptvEntry(name: _deriveNameFromUrl(rewritten), streamUrl: rewritten, groupTitle: '自定义直链');
      return _buildPreviewFromEntries(
        SourceIntakeKind.singleStream,
        [single],
        udpxyGateway: udpxyGateway,
        preferIpv6: preferIpv6,
      );
    }

    // 6. Messy multi-line clipboard text (supports `名称,url1#url2$高清` & `名称::url`)
    final expanded = _extractExpandedEntries(trimmed);
    if (expanded.subscriptions.isNotEmpty && expanded.entries.isEmpty) {
      return SourceIntakePreview(
        kind: SourceIntakeKind.subscriptionUrls,
        subscriptionUrls: [
          for (final url in expanded.subscriptions)
            normalizeSubscriptionUrl(url, githubMirrorPrefix: githubMirrorPrefix),
        ],
      );
    }
    if (expanded.entries.isNotEmpty) {
      return _buildPreviewFromEntries(
        SourceIntakeKind.mixedLines,
        expanded.entries,
        extraSubscriptions: [
          for (final url in expanded.subscriptions)
            normalizeSubscriptionUrl(url, githubMirrorPrefix: githubMirrorPrefix),
        ],
        udpxyGateway: udpxyGateway,
        preferIpv6: preferIpv6,
      );
    }

    return const SourceIntakePreview(kind: SourceIntakeKind.unknown);
  }

  /// Aggregates [entries] by normalized channel name, deduplicating URLs and
  /// sorting backup lines by IPv4/IPv6 preference and protocol stability.
  static List<AggregatedChannel> aggregateChannelSources(
    List<IptvEntry> entries, {
    String? udpxyGateway,
    bool preferIpv6 = false,
    Map<String, String>? preferredUrls,
  }) {
    final buckets = <String, _ChannelBucket>{};

    for (final entry in entries) {
      final rawUrl = entry.streamUrl.trim();
      if (rawUrl.isEmpty) continue;
      final split = _splitLabelSuffix(rawUrl);
      final isMulticastBefore = isMulticastUrl(split.url);
      final finalUrl = rewriteMulticastWithUdpxy(split.url, udpxyGateway: udpxyGateway);
      final key = normalizeChannelKey(entry.name);
      final bucketKey = key.isEmpty ? entry.name.trim().toLowerCase() : key;

      final bucket = buckets.putIfAbsent(
        bucketKey,
        () => _ChannelBucket(
          key: bucketKey,
          displayName: _cleanDisplayName(entry.name),
          group: entry.groupTitle?.trim().isNotEmpty == true ? entry.groupTitle!.trim() : '未分组',
          logo: entry.tvgLogo,
          tvgId: entry.tvgId,
        ),
      );
      if (bucket.seenUrls.add(finalUrl)) {
        bucket.lines.add(
          AggregatedStreamLine(
            url: finalUrl,
            label: split.label,
            headers: entry.httpHeaders,
            isIpv6: isIpv6Url(finalUrl),
            isMulticast: isMulticastBefore && (udpxyGateway?.trim().isEmpty ?? true),
          ),
        );
      }
    }

    final result = <AggregatedChannel>[];
    for (final bucket in buckets.values) {
      final preferredUrl = preferredUrls?[bucket.key];
      bucket.lines.sort(
        (a, b) => _linePriority(
          a,
          preferIpv6: preferIpv6,
          preferredUrl: preferredUrl,
        ).compareTo(_linePriority(b, preferIpv6: preferIpv6, preferredUrl: preferredUrl)),
      );
      result.add(
        AggregatedChannel(
          normalizedKey: bucket.key,
          displayName: bucket.displayName,
          group: bucket.group,
          lines: List.unmodifiable(bucket.lines),
          logo: bucket.logo,
          tvgId: bucket.tvgId,
        ),
      );
    }
    return result;
  }

  static int _linePriority(AggregatedStreamLine line, {required bool preferIpv6, String? preferredUrl}) {
    var score = 0;
    if (preferredUrl != null && line.url == preferredUrl) score -= 50;
    if (line.isMulticast) score += 20;
    if (line.isIpv6 != preferIpv6) score += 10;
    final lower = line.url.toLowerCase();
    if (lower.startsWith('https://')) {
      score -= 2;
    } else if (lower.startsWith('http://')) {
      score -= 1;
    }
    return score;
  }

  static SourceIntakePreview _buildPreviewFromEntries(
    SourceIntakeKind kind,
    List<IptvEntry> entries, {
    List<String> extraSubscriptions = const [],
    String? udpxyGateway,
    bool preferIpv6 = false,
  }) {
    var multicastCount = 0;
    var ipv6Count = 0;
    var headerCount = 0;

    for (final entry in entries) {
      final split = _splitLabelSuffix(entry.streamUrl.trim());
      if (isMulticastUrl(split.url)) multicastCount++;
      if (isIpv6Url(split.url)) ipv6Count++;
      if (entry.httpHeaders.isNotEmpty) headerCount++;
    }

    final aggregated = aggregateChannelSources(entries, udpxyGateway: udpxyGateway, preferIpv6: preferIpv6);

    return SourceIntakePreview(
      kind: kind,
      subscriptionUrls: List.unmodifiable(extraSubscriptions),
      channels: List.unmodifiable(aggregated),
      rawEntryCount: entries.length,
      deduplicatedChannelCount: aggregated.length,
      multicastLineCount: multicastCount,
      ipv6LineCount: ipv6Count,
      customHeaderLineCount: headerCount,
    );
  }

  static SourceIntakePreview? _tryParseTvboxJson(String text, {String? githubMirrorPrefix}) {
    try {
      final decoded = jsonDecode(_stripJsonLineComments(text));
      if (decoded is! Map<String, dynamic>) return null;
      final lives = decoded['lives'];
      if (lives is! List) return null;

      final subscriptions = <String>{};
      final epgUrls = <String>{};

      for (final item in lives.whereType<Map<String, dynamic>>()) {
        final url = item['url']?.toString().trim() ?? '';
        if (url.startsWith('http://') || url.startsWith('https://')) {
          subscriptions.add(normalizeSubscriptionUrl(url, githubMirrorPrefix: githubMirrorPrefix));
        }
        final epg = item['epg']?.toString().trim() ?? '';
        if (epg.startsWith('http://') || epg.startsWith('https://')) {
          epgUrls.add(epg);
        }
      }
      if (subscriptions.isEmpty) return null;

      return SourceIntakePreview(
        kind: SourceIntakeKind.tvboxLives,
        subscriptionUrls: List.unmodifiable(subscriptions),
        epgUrls: List.unmodifiable(epgUrls),
      );
    } on FormatException {
      return null;
    }
  }

  static String _stripBom(String text) => text.startsWith('\uFEFF') ? text.substring(1) : text;

  static String _stripJsonLineComments(String text) {
    final buffer = StringBuffer();
    var inString = false;
    var escaped = false;
    for (var i = 0; i < text.length; i++) {
      final ch = text[i];
      if (inString) {
        buffer.write(ch);
        if (escaped) {
          escaped = false;
        } else if (ch == r'\') {
          escaped = true;
        } else if (ch == '"') {
          inString = false;
        }
        continue;
      }
      if (ch == '"') {
        inString = true;
        buffer.write(ch);
        continue;
      }
      if (ch == '/' && i + 1 < text.length && text[i + 1] == '/') {
        while (i < text.length && text[i] != '\n') {
          i++;
        }
        if (i < text.length) buffer.write('\n');
        continue;
      }
      buffer.write(ch);
    }
    return buffer.toString();
  }

  static ({List<IptvEntry> entries, List<String> subscriptions}) _extractExpandedEntries(String text) {
    final entries = <IptvEntry>[];
    final subscriptions = <String>[];
    final seenSubs = <String>{};

    // First handle multi-line `#` concatenated URLs like `CCTV1,http://a.m3u8#rtmp://b/live$高清`
    for (final rawLine in text.split(RegExp(r'\r?\n'))) {
      final line = rawLine.trim();
      if (line.isEmpty || (line.startsWith('#') && !line.contains('://'))) continue;

      final comma = line.indexOf(',');
      if (comma > 0 && _multiUrlSplit.hasMatch(line.substring(comma + 1))) {
        final name = line.substring(0, comma).trim();
        final rhs = line.substring(comma + 1).trim();
        for (final part in rhs.split(_multiUrlSplit)) {
          final candidate = part.trim();
          if (candidate.contains('://')) {
            entries.add(IptvEntry(name: name, streamUrl: candidate));
          }
        }
        continue;
      }

      for (final extracted in IptvSmartExtractor.extract(line)) {
        if (_looksLikeSubscriptionUrl(extracted.url)) {
          if (seenSubs.add(extracted.url)) subscriptions.add(extracted.url);
        } else {
          entries.add(IptvEntry(name: extracted.name, streamUrl: extracted.url, groupTitle: extracted.group));
        }
      }
    }

    return (entries: entries, subscriptions: subscriptions);
  }

  static ({String url, String? label}) _splitLabelSuffix(String url) => stripTvboxLineLabel(url);

  static bool _looksLikeSubscriptionUrl(String url) {
    final lower = url.toLowerCase();
    final path = Uri.tryParse(lower)?.path ?? lower;
    return path.endsWith('.m3u') ||
        path.endsWith('.txt') ||
        path.endsWith('.json') ||
        lower.contains('raw.githubusercontent.com/') ||
        lower.contains('gist.githubusercontent.com/') ||
        lower.contains('/get.php?') ||
        lower.contains('type=m3u');
  }

  static String _cleanDisplayName(String name) {
    final stripped = name.trim().replaceAll(_bracketTags, '').trim();
    return stripped.isEmpty ? name.trim() : stripped;
  }

  static String _deriveNameFromUrl(String url) {
    final uri = Uri.tryParse(url);
    final segments = uri?.pathSegments.where((s) => s.isNotEmpty).toList() ?? const [];
    if (segments.isNotEmpty) return segments.last;
    return uri?.host ?? '自定义频道';
  }
}

final class _ChannelBucket {
  new({required this.key, required this.displayName, required this.group, this.logo, this.tvgId});

  final String key;
  final String displayName;
  final String group;
  final String? logo;
  final String? tvgId;
  final Set<String> seenUrls = {};
  final List<AggregatedStreamLine> lines = [];
}
