import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:live_iptv/src/guide/guide_parser.dart';
import 'package:live_iptv/src/guide/matcher.dart';
import 'package:live_iptv/src/library.dart';
import 'package:live_iptv/src/model.dart';
import 'package:live_iptv/src/playlist/playlist_parse_result.dart';
import 'package:live_iptv/src/playlist/playlist_parser.dart';
import 'package:live_iptv/src/playlist/smart_extractor.dart';
import 'package:live_iptv/src/reconcile.dart';
import 'package:live_iptv/src/text.dart';
import 'package:live_net/live_net.dart';
import 'package:meta/meta.dart';
import 'package:path/path.dart' as p;

/// How an import or sync ended.
enum IptvImportStatus {
  /// Saved.
  imported,

  /// The user declined to replace the playlist or guide of the same name.
  cancelled,

  /// Not a playlist or guide this app reads, or nothing in it.
  unsupportedFormat,

  /// Unreadable text or markup, a cut-off file, or an ambiguous sync; the
  /// saved data is kept.
  invalid,

  /// The download failed.
  networkFailed,

  /// The saved playlist or guide changed meanwhile; nothing was written.
  stale,

  /// Anything else (storage failure, ambiguous name).
  failed,
}

/// What an import or sync did.
@immutable
final class IptvImportResult {
  /// Creates a result.
  new(this.status, {this.id, List<PlaylistIssue> issues = const [], this.error}) : issues = List.unmodifiable(issues);

  /// How it ended.
  final IptvImportStatus status;

  /// Id of the saved playlist or guide source.
  final String? id;

  /// Lines of the playlist that were skipped.
  final List<PlaylistIssue> issues;

  /// The error behind a failure, for logs.
  final Object? error;

  /// Whether it was saved.
  bool get isImported => status == IptvImportStatus.imported;

  @override
  String toString() => 'IptvImportResult(${status.name}${error == null ? '' : ', $error'})';
}

/// Asks the user whether to replace the saved playlist or guide [name]
/// (3.x's "name exists" dialog); false keeps it.
typedef IptvReplaceConfirm = FutureOr<bool> Function(String name);

/// Exception reported when a remote subscription payload looks poisoned
/// (e.g. anti-bot HTML page or catastrophic >80% channel drop during sync).
final class SubscriptionPoisoningException implements Exception {
  /// Creates the exception with a human-readable [message].
  const new(this.message, {this.previousCount, this.incomingCount});

  /// Diagnostic reason for rejecting the update.
  final String message;

  /// Previous saved channel count when applicable.
  final int? previousCount;

  /// Incoming parsed channel count when applicable.
  final int? incomingCount;

  @override
  String toString() => 'SubscriptionPoisoningException: $message';
}

/// Guardrails preventing broken or poisoned remote updates from overwriting a working playlist.
@immutable
final class IptvSyncProtectionPolicy {
  /// Creates a protection policy.
  const new({
    this.enabled = true,
    this.rejectHtmlPayload = true,
    this.minBaselineChannels = 5,
    this.maxChannelDropRatio = 0.80,
  });

  /// Whether poisoning protection is active.
  final bool enabled;

  /// Rejects HTML error/captcha pages (e.g. `<!DOCTYPE html>`, `<html>`).
  final bool rejectHtmlPayload;

  /// Minimum existing channel count before catastrophic-drop checking applies.
  final int minBaselineChannels;

  /// Maximum allowed fractional drop (0.80 = reject when >80% channels vanish).
  final double maxChannelDropRatio;
}

final class _PlaylistRollbackSnapshot {
  const new({required this.playlist, required this.channels, required this.mappings});

  final IptvPlaylist playlist;
  final List<IptvChannel> channels;
  final List<EpgMapping> mappings;
}

/// Imports, syncs and deletes playlists and programme guides (3.x's
/// `IptvImportManager`, `IptvSyncEngine`, `EpgImportManager`,
/// `EpgSyncEngine` and `AutoSyncScheduler`), over an [IptvLibrary].
///
/// - Imports run one at a time.
/// - A playlist with the same name (case-insensitive) is replaced after
///   [IptvReplaceConfirm] (or at once with `force`); its channels keep their
///   ids through [reconcileChannels].
/// - Local playlists are copied into [playlistDirectory]
///   (`playlist_<uuid>.<ext>`), so a sync re-reads the copy; the previous
///   copy is deleted after a successful replacement when nothing else uses
///   it.
/// - Network requests use platform key [site] (proxy rules) and time out
///   after [downloadTimeout].
final class IptvImporter {
  /// Creates an importer.
  new({
    required this.library,
    required this.http,
    required this.playlistDirectory,
    required this.selectedGuideSourceId,
    this.autoSyncEnabled = _off,
    this.legacyDecoder,
    this.now = DateTime.now,
    this.newId = randomUuid,
    this.syncProtection = const IptvSyncProtectionPolicy(),
  });

  /// Platform key of IPTV downloads.
  static const String site = 'iptv';

  /// Download timeout.
  static const Duration downloadTimeout = Duration(minutes: 2);

  /// The built-in hot playlist (3.x `AutoSyncScheduler`).
  static const String hotPlaylistUrl = 'https://iptv-org.github.io/iptv/countries/cn.m3u';

  /// Automatic fallback mirrors if [hotPlaylistUrl] fails or is poisoned.
  static const List<String> hotPlaylistFallbacks = [
    'https://fastly.jsdelivr.net/gh/best-fan/iptv-sources@main/cn_all.m3u8',
    'https://fastly.jsdelivr.net/gh/vbskycn/iptv@master/tv/iptv4.m3u',
  ];

  /// High-availability curated public IPTV playlist presets (live-probed).
  static const List<({String name, String url, String desc})> curatedPresets = [
    (
      name: '央视与各省卫视（每日测速 · IPv4 优选）',
      url: 'https://fastly.jsdelivr.net/gh/best-fan/iptv-sources@main/cn_all.m3u8',
      desc: '每日自动化测速 386 频道，jsDelivr CDN 加速，CCTV 全套与各省卫视',
    ),
    (
      name: 'vbskycn/iptv (IPv4 精选源)',
      url: 'https://fastly.jsdelivr.net/gh/vbskycn/iptv@master/tv/iptv4.m3u',
      desc: 'jsDelivr CDN 加速，稳定 IPv4 央视高清、主流卫视与精选地方台',
    ),
    (
      name: 'fanmingming/live (IPv6 专线 · 含台标)',
      url: 'https://fastly.jsdelivr.net/gh/fanmingming/live@main/tv/m3u/ipv6.m3u',
      desc: '需设备具备 IPv6 网络；含高清台标、EPG 映射与央视卫视纯净源',
    ),
    (
      name: '央视频道高清精选',
      url: 'https://fastly.jsdelivr.net/gh/best-fan/iptv-sources@main/cn_cctv.m3u8',
      desc: 'CCTV-1 至 CCTV-17、CCTV-5+、CCTV-4K 官方转播源',
    ),
    (
      name: '各省卫视频道精选',
      url: 'https://fastly.jsdelivr.net/gh/best-fan/iptv-sources@main/cn_province.m3u8',
      desc: '湖南卫视、浙江卫视、江苏卫视、北京卫视、东方卫视等全套',
    ),
    (
      name: 'Free-TV/IPTV (全球综合公益源)',
      url: 'https://fastly.jsdelivr.net/gh/Free-TV/IPTV@master/playlist.m3u8',
      desc: '全球 2,100+ 开源公益频道，涵盖世界多国新闻、体育与电台',
    ),
    (
      name: '热门赛事与游戏专线',
      url: 'https://fastly.jsdelivr.net/gh/YanG-1989/m3u@main/Gather.m3u',
      desc: '电竞赛事轮播、体育专线与影视轮播聚合',
    ),
    (
      name: 'iptv-org 综合列表（国际社区源）',
      url: 'https://iptv-org.github.io/iptv/countries/cn.m3u',
      desc: 'iptv-org 国际开源社区维护的中国频道列表',
    ),
  ];

  /// Ordered fallback mirror URLs for curated playlist presets.
  static const Map<String, List<String>> curatedPresetMirrors = {
    'https://fastly.jsdelivr.net/gh/best-fan/iptv-sources@main/cn_all.m3u8': [
      'https://gcore.jsdelivr.net/gh/best-fan/iptv-sources@main/cn_all.m3u8',
      'https://raw.githubusercontent.com/best-fan/iptv-sources/main/cn_all.m3u8',
      'https://fastly.jsdelivr.net/gh/vbskycn/iptv@master/tv/iptv4.m3u',
    ],
    'https://fastly.jsdelivr.net/gh/best-fan/iptv-sources@main/cn_cctv.m3u8': [
      'https://gcore.jsdelivr.net/gh/best-fan/iptv-sources@main/cn_cctv.m3u8',
      'https://raw.githubusercontent.com/best-fan/iptv-sources/main/cn_cctv.m3u8',
    ],
    'https://fastly.jsdelivr.net/gh/best-fan/iptv-sources@main/cn_province.m3u8': [
      'https://gcore.jsdelivr.net/gh/best-fan/iptv-sources@main/cn_province.m3u8',
      'https://raw.githubusercontent.com/best-fan/iptv-sources/main/cn_province.m3u8',
    ],
    'https://fastly.jsdelivr.net/gh/vbskycn/iptv@master/tv/iptv4.m3u': [
      'https://gcore.jsdelivr.net/gh/vbskycn/iptv@master/tv/iptv4.m3u',
      'https://raw.githubusercontent.com/vbskycn/iptv/master/tv/iptv4.m3u',
    ],
    'https://fastly.jsdelivr.net/gh/fanmingming/live@main/tv/m3u/ipv6.m3u': [
      'https://gcore.jsdelivr.net/gh/fanmingming/live@main/tv/m3u/ipv6.m3u',
      'https://raw.githubusercontent.com/fanmingming/live/main/tv/m3u/ipv6.m3u',
    ],
    'https://fastly.jsdelivr.net/gh/Free-TV/IPTV@master/playlist.m3u8': [
      'https://gcore.jsdelivr.net/gh/Free-TV/IPTV@master/playlist.m3u8',
      'https://raw.githubusercontent.com/Free-TV/IPTV/master/playlist.m3u8',
    ],
    'https://fastly.jsdelivr.net/gh/YanG-1989/m3u@main/Gather.m3u': [
      'https://gcore.jsdelivr.net/gh/YanG-1989/m3u@main/Gather.m3u',
      'https://raw.githubusercontent.com/YanG-1989/m3u/main/Gather.m3u',
    ],
  };

  /// Presets that primarily carry IPv6-only streams.
  static const Set<String> ipv6OnlyPresetUrls = {
    'https://fastly.jsdelivr.net/gh/fanmingming/live@main/tv/m3u/ipv6.m3u',
  };

  /// High-availability curated public EPG programme guide presets.
  static const List<({String name, String url, String desc})> curatedEpgPresets = [
    (name: 'suzukua EPG (精选主源 gzip 压缩)', url: 'https://epg.zsdc.eu.org/t.xml.gz', desc: '覆盖央视、各大省市卫视及主要数字频道，体积小加载快'),
    (
      name: '112114 EPG (521 频道 gzip 加速)',
      url: 'https://epg.112114.xyz/pp.xml.gz',
      desc: '覆盖 521 个频道，体积仅 ~217 KB，国内访问速度快',
    ),
    (name: 'fanmingming EPG (备用纯净源)', url: 'https://live.fanmingming.cn/e.xml', desc: '包含央视、卫视、数字电台等节目预告单'),
    (name: 'YanG-1989 EPG (赛事与轮播专用)', url: 'https://iptv.yang-1989.xyz/epg.xml.gz', desc: '适配咪咕体育、赛事与轮播源节目预告'),
  ];

  /// Automatic fallback mirrors for curated EPG presets.
  static const Map<String, List<String>> curatedEpgMirrors = {
    'https://epg.zsdc.eu.org/t.xml.gz': [
      'https://epg.112114.xyz/pp.xml.gz',
      'https://live.fanmingming.cn/e.xml',
      'https://live.fanmingming.com/e.xml',
    ],
    'https://epg.112114.xyz/pp.xml.gz': ['https://epg.zsdc.eu.org/t.xml.gz', 'https://live.fanmingming.cn/e.xml'],
    'https://live.fanmingming.cn/e.xml': ['https://live.fanmingming.com/e.xml', 'https://epg.112114.xyz/pp.xml.gz'],
    'https://iptv.yang-1989.xyz/epg.xml.gz': ['https://epg.112114.xyz/pp.xml.gz', 'https://epg.zsdc.eu.org/t.xml.gz'],
  };

  /// The default programme guide (3.x `AutoSyncScheduler`).
  static const String defaultGuideUrl = 'https://epg.zsdc.eu.org/t.xml.gz';

  /// Automatic fallback mirrors for [defaultGuideUrl].
  static const List<String> defaultGuideFallbacks = [
    'https://epg.112114.xyz/pp.xml.gz',
    'https://live.fanmingming.cn/e.xml',
    'https://live.fanmingming.com/e.xml',
  ];

  /// Name of the built-in playlist and guide (3.x `iptvHotFile` without its
  /// extension).
  static const String hotName = 'hot';

  /// User-Agent of guide downloads (3.x's desktop Chrome string).
  static const String guideUserAgent =
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Safari/537.36';

  /// Guide programmes older than this are pruned after a guide import.
  static const Duration programmeRetention = Duration(days: 2);

  /// Automatic sync interval bounds in hours (3.x settings).
  static const int minAutoSyncHours = 2;

  /// Upper bound of the interval.
  static const int maxAutoSyncHours = 72;

  /// Default interval.
  static const int defaultAutoSyncHours = 24;

  static bool _off() => false;

  /// Storage.
  final IptvLibrary library;

  /// Transport for downloads.
  final LiveHttp http;

  /// Where copies of local playlists are kept.
  final Directory playlistDirectory;

  /// The selected guide source id (3.x setting `selectedSourceId`); empty
  /// when none. Mappings are rebuilt against it after a playlist import.
  final String Function() selectedGuideSourceId;

  /// Whether new network playlists sync automatically (3.x setting
  /// `isAutoSyncEnabled`).
  final bool Function() autoSyncEnabled;

  /// Decoder for playlists that are not UTF-8 (GBK in the app).
  final IptvLegacyDecoder? legacyDecoder;

  /// Clock.
  final DateTime Function() now;

  /// New ids.
  final String Function() newId;

  /// Guardrails protecting saved playlists against poisoned remote syncs.
  final IptvSyncProtectionPolicy syncProtection;

  final Map<String, _PlaylistRollbackSnapshot> _rollbackSnapshots = {};

  /// Whether a pre-update rollback snapshot is available for [playlistId].
  bool hasRollbackSnapshot(String playlistId) => _rollbackSnapshots.containsKey(playlistId);

  /// Restores [playlistId] to the last pre-update snapshot saved before an overwrite.
  Future<bool> rollbackPlaylist(String playlistId) => _serial(() async {
    final snapshot = _rollbackSnapshots.remove(playlistId);
    if (snapshot == null) return false;
    final current = await library.playlist(playlistId);
    final currentMappings = await library.mappings(playlistId);
    final snapshotChannelIds = {for (final m in snapshot.mappings) m.channelId};
    final deletes = [
      for (final m in currentMappings)
        if (!snapshotChannelIds.contains(m.channelId)) m,
    ];
    await library.savePlaylist(
      snapshot.playlist,
      snapshot.channels,
      expected: current,
      mappings: (upserts: snapshot.mappings, deletes: deletes),
    );
    return true;
  });

  static bool _looksLikeHtmlErrorPage(String text) {
    final sample = text.trimLeft();
    if (sample.isEmpty) return false;
    final lower = (sample.length > 512 ? sample.substring(0, 512) : sample).toLowerCase();
    return lower.startsWith('<!doctype html') ||
        lower.startsWith('<html') ||
        lower.contains('<head>') ||
        lower.contains('cloudflare');
  }

  Future<void> _tail = Future.value();
  Future<IptvImportResult>? _hotLoad;
  Future<EpgSource?>? _guideLoad;

  Future<T> _serial<T>(Future<T> Function() task) {
    final result = _tail.then((_) => task());
    _tail = result.then<void>((_) {}, onError: (Object _) {});
    return result;
  }

  // Playlists ---------------------------------------------------------------

  /// Imports playlist [bytes] in [format] as [name]. [url] is the network
  /// source; without it a copy is kept for syncs. [expected] makes this a
  /// sync of that saved playlist.
  Future<IptvImportResult> importPlaylist({
    required List<int> bytes,
    required IptvPlaylistFormat format,
    required String name,
    String url = '',
    bool isHot = false,
    bool force = false,
    bool isPrivate = false,
    IptvPlaylist? expected,
    IptvReplaceConfirm? confirmReplace,
    bool Function()? canCommit,
  }) => _importPlaylist(
    bytes: bytes,
    format: format,
    name: name,
    url: url,
    isHot: isHot,
    force: force,
    isPrivate: isPrivate,
    expected: expected,
    confirmReplace: confirmReplace,
    canCommit: canCommit,
  );

  Future<IptvImportResult> _importPlaylist({
    required List<int> bytes,
    required IptvPlaylistFormat format,
    required String name,
    String url = '',
    bool isHot = false,
    bool force = false,
    bool isPrivate = false,
    IptvPlaylist? expected,
    IptvReplaceConfirm? confirmReplace,
    ({IptvPlaylist? value})? hotSnapshot,
    bool Function()? canCommit,
  }) async {
    final isPrivateEffective = isPrivate || expected?.isPrivate == true;
    final cleanName = name.trim();
    if (cleanName.isEmpty) return IptvImportResult(IptvImportStatus.invalid, error: 'Empty playlist name');
    final String text;
    try {
      text = await decodePlaylistBytes(Uint8List.fromList(bytes), legacy: legacyDecoder);
    } on FormatException catch (e) {
      return IptvImportResult(IptvImportStatus.invalid, error: e);
    }
    if (syncProtection.enabled && syncProtection.rejectHtmlPayload && _looksLikeHtmlErrorPage(text)) {
      return IptvImportResult(
        IptvImportStatus.invalid,
        error: const SubscriptionPoisoningException('Rejected HTML error or anti-bot page payload'),
      );
    }
    final baseUri = url.trim().isNotEmpty ? Uri.tryParse(url.trim()) : null;
    final parsed = parsePlaylist(text, format, baseUri: baseUri != null && baseUri.hasScheme ? baseUri : null);
    if (parsed.truncated) return IptvImportResult(IptvImportStatus.invalid, issues: parsed.issues);
    if (parsed.entries.isEmpty) return IptvImportResult(IptvImportStatus.unsupportedFormat, issues: parsed.issues);
    return await _serial(() async {
      File? staged;
      var committed = false;
      try {
        if (canCommit != null && !canCommit()) return IptvImportResult(IptvImportStatus.cancelled);
        final IptvPlaylist? existing;
        if (hotSnapshot != null) {
          existing = await library.playlist(IptvPlaylist.hotId);
          if (existing != hotSnapshot.value) return IptvImportResult(IptvImportStatus.stale);
        } else if (expected != null) {
          existing = await library.playlist(expected.id);
          if (existing != expected) return IptvImportResult(IptvImportStatus.stale);
        } else if (isHot) {
          existing = await library.playlist(IptvPlaylist.hotId);
        } else {
          final matches = [
            for (final playlist in await library.playlists())
              if (!playlist.isHot &&
                  playlist.isPrivate == isPrivateEffective &&
                  playlist.name.trim().toLowerCase() == cleanName.toLowerCase())
                playlist,
          ];
          if (matches.length > 1) {
            final byUrl = [
              for (final playlist in matches)
                if (url.isNotEmpty && playlist.source == url) playlist,
            ];
            if (byUrl.length != 1) {
              return IptvImportResult(IptvImportStatus.failed, error: 'Several saved playlists share this name');
            }
            existing = byUrl.single;
          } else {
            existing = matches.firstOrNull;
          }
        }
        if (existing != null && !isHot && !force && !(await confirmReplace?.call(cleanName) ?? false)) {
          return IptvImportResult(IptvImportStatus.cancelled);
        }
        final id = existing?.id ?? (isHot ? IptvPlaylist.hotId : newId());
        if (url.isEmpty) {
          await playlistDirectory.create(recursive: true);
          staged = File(p.join(playlistDirectory.path, 'playlist_${newId()}${format.extension}'));
          await staged.writeAsBytes(bytes, flush: true);
        }
        final source = url.isEmpty ? staged!.path : url;
        final time = now();
        final incomingEntries = isPrivateEffective
            ? [for (final e in parsed.entries) e.copyWith(isPrivate: true)]
            : parsed.entries;
        final previousChannels = await library.channels(id);
        final previousMappings = await library.mappings(id);
        if (syncProtection.enabled &&
            existing != null &&
            previousChannels.length >= syncProtection.minBaselineChannels) {
          final dropRatio = (previousChannels.length - incomingEntries.length) / previousChannels.length;
          if (dropRatio > syncProtection.maxChannelDropRatio) {
            return IptvImportResult(
              IptvImportStatus.invalid,
              error: SubscriptionPoisoningException(
                'Blocked poisoned sync: channel count dropped from ${previousChannels.length} to ${incomingEntries.length}',
                previousCount: previousChannels.length,
                incomingCount: incomingEntries.length,
              ),
            );
          }
        }
        final channels = reconcileChannels(
          playlistId: id,
          previous: previousChannels,
          incoming: incomingEntries,
          newId: newId,
        );
        final playlist =
            existing?.copyWith(
              name: cleanName,
              format: format,
              source: source,
              lastRefresh: time,
              isPrivate: isPrivateEffective,
            ) ??
            IptvPlaylist(
              id: id,
              name: cleanName,
              format: format,
              source: source,
              lastRefresh: time,
              createdAt: time,
              autoUpdate: url.isNotEmpty && autoSyncEnabled(),
              isPrivate: isPrivateEffective,
            );
        final sourceId = selectedGuideSourceId();
        final mappings = rebuildMappings(
          playlistId: id,
          sourceId: sourceId,
          channels: channels,
          guideChannels: sourceId.isEmpty ? const [] : await library.guideChannels(sourceId),
          previous: previousMappings,
        );
        if (canCommit != null && !canCommit()) return IptvImportResult(IptvImportStatus.cancelled);
        if (existing != null) {
          _rollbackSnapshots[id] = _PlaylistRollbackSnapshot(
            playlist: existing,
            channels: List.unmodifiable(previousChannels),
            mappings: List.unmodifiable(previousMappings),
          );
        }
        await library.savePlaylist(playlist, channels, expected: existing, mappings: mappings);
        committed = true;
        if (existing != null && existing.source != source) await _deleteOwnedCopy(existing);
        return IptvImportResult(IptvImportStatus.imported, id: id, issues: parsed.issues);
      } on AmbiguousChannelIdentity catch (e) {
        return IptvImportResult(IptvImportStatus.invalid, error: e);
      } on StaleIptvSnapshot catch (e) {
        return IptvImportResult(IptvImportStatus.stale, error: e);
      } on Object catch (e) {
        return IptvImportResult(IptvImportStatus.failed, error: e);
      } finally {
        if (!committed && staged != null) await _tryDelete(staged);
      }
    });
  }

  /// Downloads and imports the playlist at [url] (3.x `importFromNetworkUrl`):
  /// `#EXTM3U` content is M3U, a `,#genre#` line or a `.txt` path is TXT, a
  /// `.m3u`/`.m3u8` path is M3U, anything else is not a playlist. [name]
  /// defaults to the last path segment without extensions.
  Future<IptvImportResult> importPlaylistFromUrl(
    String url, {
    String? name,
    bool isHot = false,
    bool force = false,
    bool isPrivate = false,
    IptvReplaceConfirm? confirmReplace,
    bool Function()? canCommit,
  }) => _importPlaylistFromUrl(
    url,
    name: name,
    isHot: isHot,
    force: force,
    isPrivate: isPrivate,
    confirmReplace: confirmReplace,
    canCommit: canCommit,
  );

  Future<IptvImportResult> _importPlaylistFromUrl(
    String url, {
    String? name,
    bool isHot = false,
    bool force = false,
    bool isPrivate = false,
    IptvReplaceConfirm? confirmReplace,
    ({IptvPlaylist? value})? hotSnapshot,
    bool Function()? canCommit,
  }) async {
    final uri = Uri.tryParse(url.trim());
    if (uri == null || !isHttpUrl(url)) return IptvImportResult(IptvImportStatus.invalid, error: 'Not an http URL');
    final List<int> bytes;
    try {
      bytes = await _download(uri);
    } on Object catch (e) {
      return IptvImportResult(IptvImportStatus.networkFailed, error: e);
    }
    if (canCommit != null && !canCommit()) return IptvImportResult(IptvImportStatus.cancelled);
    final String text;
    try {
      text = await decodePlaylistBytes(Uint8List.fromList(bytes), legacy: legacyDecoder);
    } on FormatException catch (e) {
      return IptvImportResult(IptvImportStatus.invalid, error: e);
    }
    final format = detectPlaylistFormat(text, path: uri.path);
    if (format == null) return IptvImportResult(IptvImportStatus.unsupportedFormat);
    return await _importPlaylist(
      bytes: bytes,
      format: format,
      name: baseName(name ?? uri.path),
      url: url.trim(),
      isHot: isHot,
      force: force,
      isPrivate: isPrivate,
      confirmReplace: confirmReplace,
      hotSnapshot: hotSnapshot,
      canCommit: canCommit,
    );
  }

  /// Imports pasted or received playlist [text] as [name] (3.x
  /// `importFromWebString`): `#EXTM3U` is M3U, a `.txt` name or a
  /// `,#genre#` line is TXT, anything else M3U. A copy is kept.
  Future<IptvImportResult> importPlaylistText(
    String text,
    String name, {
    bool force = false,
    bool isPrivate = false,
    IptvReplaceConfirm? confirmReplace,
    bool Function()? canCommit,
  }) async {
    final trimmed = text.trim();
    final format = trimmed.startsWith('#EXTM3U')
        ? IptvPlaylistFormat.m3u
        : name.toLowerCase().endsWith('.txt') || trimmed.contains(',#genre#')
        ? IptvPlaylistFormat.txt
        : trimmed.startsWith('{') || trimmed.startsWith('[') || name.toLowerCase().endsWith('.json')
        ? IptvPlaylistFormat.json
        : IptvPlaylistFormat.m3u;
    return await importPlaylist(
      bytes: utf8.encode(text),
      format: format,
      name: baseName(name),
      force: force,
      isPrivate: isPrivate,
      confirmReplace: confirmReplace,
      canCommit: canCommit,
    );
  }

  /// Imports multiple [sources] as separate playlists, invoking [onProgress]
  /// after each source completes.
  Future<({int succeeded, int failed, List<String> failedNames})> importBatchSources({
    required List<ExtractedSource> sources,
    bool isPrivate = false,
    void Function(int current, int total, String currentName)? onProgress,
    IptvReplaceConfirm? confirmReplace,
    bool Function()? canCommit,
  }) async {
    var succeeded = 0;
    var failed = 0;
    final failedNames = <String>[];
    for (var i = 0; i < sources.length; i++) {
      if (canCommit != null && !canCommit()) break;
      final src = sources[i];
      onProgress?.call(i + 1, sources.length, src.name);
      try {
        final result = await importPlaylistFromUrl(
          src.url,
          name: src.name,
          isPrivate: isPrivate,
          confirmReplace: confirmReplace,
          canCommit: canCommit,
        );
        if (result.isImported) {
          succeeded++;
        } else {
          failed++;
          failedNames.add(src.name);
        }
      } on Object catch (_) {
        failed++;
        failedNames.add(src.name);
      }
    }
    return (succeeded: succeeded, failed: failed, failedNames: failedNames);
  }

  /// Downloads each source in [sources], tags each channel with its source name
  /// as group title, and aggregates them into one combined playlist named [name].
  Future<IptvImportResult> importAggregatedSources({
    required List<ExtractedSource> sources,
    required String name,
    bool isPrivate = false,
    void Function(int current, int total, String currentName)? onProgress,
    IptvReplaceConfirm? confirmReplace,
    bool Function()? canCommit,
  }) async {
    final buffer = StringBuffer('#EXTM3U\n');
    var totalChannels = 0;

    for (var i = 0; i < sources.length; i++) {
      if (canCommit != null && !canCommit()) return IptvImportResult(IptvImportStatus.cancelled);
      final src = sources[i];
      onProgress?.call(i + 1, sources.length, src.name);
      final uri = Uri.tryParse(src.url.trim());
      if (uri == null || !isHttpUrl(src.url)) continue;

      try {
        final bytes = await _download(uri);
        if (canCommit != null && !canCommit()) return IptvImportResult(IptvImportStatus.cancelled);
        final text = await decodePlaylistBytes(Uint8List.fromList(bytes), legacy: legacyDecoder);
        final format = detectPlaylistFormat(text, path: uri.path);
        if (format == null) continue;
        final parsed = parsePlaylist(text, format, baseUri: uri.hasScheme ? uri : null);
        for (final entry in parsed.entries) {
          totalChannels++;
          String esc(String s) => s.replaceAll('"', "'");
          final logoAttr = entry.tvgLogo != null ? ' tvg-logo="${esc(entry.tvgLogo!)}"' : '';
          final idAttr = entry.tvgId != null ? ' tvg-id="${esc(entry.tvgId!)}"' : '';
          final groupAttr = ' group-title="${esc(src.name)}"';
          final nameAttr = ' tvg-name="${esc(entry.name)}"';
          buffer.writeln('#EXTINF:-1$groupAttr$idAttr$nameAttr$logoAttr,${entry.name}');
          if (entry.httpHeaders.isNotEmpty) {
            buffer.writeln('#EXTHTTP:${jsonEncode(entry.httpHeaders)}');
          }
          buffer.writeln(entry.streamUrl);
        }
      } on Object catch (_) {
        // Skip individual failed sources during aggregation.
      }
    }

    if (totalChannels == 0) {
      return IptvImportResult(IptvImportStatus.invalid, error: 'No channels could be aggregated from sources');
    }

    return await importPlaylistText(
      buffer.toString(),
      name,
      isPrivate: isPrivate,
      confirmReplace: confirmReplace,
      canCommit: canCommit,
    );
  }

  /// Imports a local `.m3u`, `.m3u8` or `.txt` [file] (3.x picker and share
  /// imports); [name] defaults to the file name without extensions.
  Future<IptvImportResult> importPlaylistFile(
    File file, {
    String? name,
    bool force = false,
    bool isPrivate = false,
    IptvReplaceConfirm? confirmReplace,
    bool Function()? canCommit,
  }) async {
    final format = IptvPlaylistFormat.fromPath(file.path);
    if (format == null) return IptvImportResult(IptvImportStatus.unsupportedFormat);
    final List<int> bytes;
    try {
      bytes = await file.readAsBytes();
    } on FileSystemException catch (e) {
      return IptvImportResult(IptvImportStatus.failed, error: e);
    }
    return await importPlaylist(
      bytes: bytes,
      format: format,
      name: name ?? baseName(file.path),
      force: force,
      isPrivate: isPrivate,
      confirmReplace: confirmReplace,
      canCommit: canCommit,
    );
  }

  /// Re-reads saved [playlist] from its source and replaces its channels
  /// (3.x `IptvSyncEngine.syncPlaylist`). Network sources are read as bytes
  /// like an import (3.x read them as UTF-8 text, garbling GBK lists); an
  /// M3U source must start with `#EXTM3U` and a TXT source must hold a
  /// comma.
  Future<IptvImportResult> syncPlaylist(IptvPlaylist playlist) async {
    final source = playlist.source.trim();
    if (source.isEmpty) return IptvImportResult(IptvImportStatus.invalid, error: 'Playlist has no source');
    final List<int> bytes;
    if (playlist.isRemote) {
      try {
        bytes = await _download(Uri.parse(source));
      } on Object catch (e) {
        return IptvImportResult(IptvImportStatus.networkFailed, error: e);
      }
      final String text;
      try {
        text = (await decodePlaylistBytes(Uint8List.fromList(bytes), legacy: legacyDecoder)).trim();
      } on FormatException catch (e) {
        return IptvImportResult(IptvImportStatus.invalid, error: e);
      }
      final valid = switch (playlist.format) {
        IptvPlaylistFormat.txt => text.contains(','),
        IptvPlaylistFormat.json => text.startsWith('{') || text.startsWith('['),
        IptvPlaylistFormat.m3u => text.startsWith('#EXTM3U'),
      };
      if (text.isEmpty || !valid) return IptvImportResult(IptvImportStatus.unsupportedFormat);
    } else {
      try {
        bytes = await _localFile(source).readAsBytes();
      } on FileSystemException catch (e) {
        return IptvImportResult(IptvImportStatus.failed, error: e);
      }
    }
    return await importPlaylist(
      bytes: bytes,
      format: playlist.format,
      name: playlist.name,
      url: playlist.isRemote ? source : '',
      isHot: playlist.isHot,
      force: true,
      isPrivate: playlist.isPrivate,
      expected: playlist,
    );
  }

  /// Deletes saved [expected] with its channels and its kept copy; false
  /// when it changed meanwhile.
  Future<bool> deletePlaylist(IptvPlaylist expected) => _serial(() async {
    if (!await library.deletePlaylist(expected)) return false;
    await _deleteOwnedCopy(expected);
    return true;
  });

  /// Imports the built-in playlist for recommendations or first-visit
  /// settings; calls while one runs share its result. [hotRemoved] is read
  /// again before saving, so a deletion preference restored during the
  /// download is respected. A changed or deleted stored snapshot is never
  /// overwritten by the late result. With [onlyIfMissing], an existing row
  /// makes initialization stale without downloading, even when the caller
  /// saw an older empty overview. Recommendations can still refill an
  /// existing row with no channels by leaving this false.
  Future<IptvImportResult> loadHotPlaylist({bool Function()? hotRemoved, bool onlyIfMissing = false}) =>
      _hotLoad ??= _loadHotPlaylist(hotRemoved, onlyIfMissing: onlyIfMissing).whenComplete(() => _hotLoad = null);

  Future<IptvImportResult> _loadHotPlaylist(bool Function()? hotRemoved, {required bool onlyIfMissing}) async {
    bool canCommit() => !(hotRemoved?.call() ?? false);
    if (!canCommit()) return IptvImportResult(IptvImportStatus.cancelled);
    try {
      final snapshot = (value: await library.playlist(IptvPlaylist.hotId));
      if (!canCommit()) return IptvImportResult(IptvImportStatus.cancelled);
      if (onlyIfMissing && snapshot.value != null) return IptvImportResult(IptvImportStatus.stale);
      return await importPlaylistWithFallback(
        [hotPlaylistUrl, ...hotPlaylistFallbacks],
        name: hotName,
        isHot: true,
        force: true,
        hotSnapshot: snapshot,
        canCommit: canCommit,
      );
    } on Object catch (error) {
      return IptvImportResult(IptvImportStatus.failed, error: error);
    }
  }

  // Guides ------------------------------------------------------------------

  /// Imports guide [bytes] (XMLTV, gzip or not, or JSON) as [name]; [source]
  /// is its URL or file path. [expected] makes this a sync.
  Future<IptvImportResult> importGuide({
    required List<int> bytes,
    required String name,
    required String source,
    bool force = false,
    EpgSource? expected,
    IptvReplaceConfirm? confirmReplace,
  }) async {
    final cleanName = name.trim();
    final ParsedGuide parsed;
    try {
      parsed = parseGuide(decodeGuideBytes(bytes));
    } on FormatException catch (e) {
      return IptvImportResult(IptvImportStatus.invalid, error: e);
    }
    if (parsed.isEmpty) return IptvImportResult(IptvImportStatus.unsupportedFormat);
    return await _serial(() async {
      try {
        final List<EpgSource> matched;
        if (expected != null) {
          final current = await library.guideSource(expected.id);
          if (current != expected) return IptvImportResult(IptvImportStatus.stale);
          matched = [current!];
        } else {
          matched = [
            for (final source in await library.guideSources())
              if (source.name.trim().toLowerCase() == cleanName.toLowerCase()) source,
          ];
        }
        if (matched.isNotEmpty && !force && !(await confirmReplace?.call(cleanName) ?? false)) {
          return IptvImportResult(IptvImportStatus.cancelled);
        }
        final existing = matched.firstOrNull;
        final id = existing?.id ?? newId();
        final time = now();
        final channels = <String, EpgChannel>{
          for (final channel in parsed.channels)
            channel.id: EpgChannel(
              sourceId: id,
              channelId: channel.id,
              displayName: channel.primaryName,
              iconUrl: channel.iconUrl,
            ),
        };
        for (final programme in parsed.programmes) {
          if (programme.channelId.isNotEmpty && !channels.containsKey(programme.channelId)) {
            channels[programme.channelId] = EpgChannel(
              sourceId: id,
              channelId: programme.channelId,
              displayName: programme.channelId,
            );
          }
        }
        final programmes = [
          for (final programme in parsed.programmes)
            if (programme.channelId.isNotEmpty && programme.title.isNotEmpty) programme.inSource(id),
        ];
        final saved =
            existing?.copyWith(name: cleanName, source: source, lastRefresh: time) ??
            EpgSource(id: id, name: cleanName, source: source, lastRefresh: time, createdAt: time);
        await library.saveGuide(
          saved,
          channels.values.toList(),
          programmes,
          expected: existing,
          duplicates: matched.skip(1).toList(),
        );
        await library.pruneProgrammes(time.subtract(programmeRetention));
        return IptvImportResult(IptvImportStatus.imported, id: id);
      } on StaleIptvSnapshot catch (e) {
        return IptvImportResult(IptvImportStatus.stale, error: e);
      } on Object catch (e) {
        return IptvImportResult(IptvImportStatus.failed, error: e);
      }
    });
  }

  /// Downloads and imports the guide at [url]; [name] defaults to the last
  /// path segment without extensions.
  Future<IptvImportResult> importGuideFromUrl(
    String url, {
    String? name,
    bool force = false,
    IptvReplaceConfirm? confirmReplace,
  }) async {
    final uri = Uri.tryParse(url.trim());
    if (uri == null || !isHttpUrl(url)) return IptvImportResult(IptvImportStatus.invalid, error: 'Not an http URL');
    final List<int> bytes;
    try {
      bytes = await _download(uri, headers: const {'user-agent': guideUserAgent});
    } on Object catch (e) {
      return IptvImportResult(IptvImportStatus.networkFailed, error: e);
    }
    return await importGuide(
      bytes: bytes,
      name: baseName(name ?? uri.path),
      source: url.trim(),
      force: force,
      confirmReplace: confirmReplace,
    );
  }

  /// Imports a local `.xml`, `.gz` or `.json` guide [file].
  Future<IptvImportResult> importGuideFile(
    File file, {
    String? name,
    bool force = false,
    IptvReplaceConfirm? confirmReplace,
  }) async {
    final extension = p.extension(file.path).toLowerCase();
    if (!const {'.xml', '.gz', '.json'}.contains(extension)) {
      return IptvImportResult(IptvImportStatus.unsupportedFormat);
    }
    final List<int> bytes;
    try {
      bytes = await file.readAsBytes();
    } on FileSystemException catch (e) {
      return IptvImportResult(IptvImportStatus.failed, error: e);
    }
    return await importGuide(
      bytes: bytes,
      name: name ?? baseName(file.path),
      source: file.path,
      force: force,
      confirmReplace: confirmReplace,
    );
  }

  /// Re-reads saved guide [source] (3.x `EpgSyncEngine.updateEpgCache`).
  Future<IptvImportResult> syncGuide(EpgSource source) async {
    final location = source.source.trim();
    if (location.isEmpty) return IptvImportResult(IptvImportStatus.invalid, error: 'Guide has no source');
    final List<int> bytes;
    try {
      bytes = source.isRemote
          ? await _download(Uri.parse(location), headers: const {'user-agent': guideUserAgent})
          : await _localFile(location).readAsBytes();
    } on FileSystemException catch (e) {
      return IptvImportResult(IptvImportStatus.failed, error: e);
    } on Object catch (e) {
      return IptvImportResult(IptvImportStatus.networkFailed, error: e);
    }
    return await importGuide(bytes: bytes, name: source.name, source: location, force: true, expected: source);
  }

  /// Deletes saved guide [expected] with its data; false when it changed.
  Future<bool> deleteGuide(EpgSource expected) => _serial(() => library.deleteGuideSource(expected));

  /// Imports the default guide, then returns the first guide source, which
  /// the caller selects when none is selected (3.x
  /// `loadDefaultEpgResources`). Calls while one runs share it.
  /// Imports a playlist trying [urls] in order until one succeeds or is cancelled.
  Future<IptvImportResult> importPlaylistWithFallback(
    List<String> urls, {
    required String name,
    bool isHot = false,
    bool isPrivate = false,
    bool force = false,
    ({IptvPlaylist? value})? hotSnapshot,
    IptvReplaceConfirm? confirmReplace,
    bool Function()? canCommit,
  }) async {
    IptvImportResult? last;
    for (final url in urls) {
      if (canCommit != null && !canCommit()) {
        return IptvImportResult(IptvImportStatus.cancelled);
      }
      final result = await _importPlaylistFromUrl(
        url,
        name: name,
        isHot: isHot,
        isPrivate: isPrivate,
        force: force,
        hotSnapshot: hotSnapshot,
        confirmReplace: confirmReplace,
        canCommit: canCommit,
      );
      last = result;
      if (result.isImported || result.status == IptvImportStatus.cancelled || result.status == IptvImportStatus.stale) {
        return result;
      }
    }
    return last ?? IptvImportResult(IptvImportStatus.networkFailed);
  }

  /// Imports a guide trying [urls] in order until one succeeds or is cancelled.
  Future<IptvImportResult> importGuideWithFallback(
    List<String> urls, {
    required String name,
    bool force = false,
    IptvReplaceConfirm? confirmReplace,
  }) async {
    IptvImportResult? last;
    for (final url in urls) {
      final result = await importGuideFromUrl(url, name: name, force: force, confirmReplace: confirmReplace);
      last = result;
      if (result.isImported || result.status == IptvImportStatus.cancelled || result.status == IptvImportStatus.stale) {
        return result;
      }
    }
    return last ?? IptvImportResult(IptvImportStatus.networkFailed);
  }

  /// Imports the default guide, then returns the first guide source, which
  /// the caller selects when none is selected (3.x
  /// `loadDefaultEpgResources`). Calls while one runs share it.
  Future<EpgSource?> loadDefaultGuide() => _guideLoad ??= () async {
    await importGuideWithFallback([defaultGuideUrl, ...defaultGuideFallbacks], name: hotName, force: true);
    return (await library.guideSources()).firstOrNull;
  }().whenComplete(() => _guideLoad = null);

  // Automatic sync ----------------------------------------------------------

  /// [hours] within the allowed interval.
  static int normalizeAutoSyncHours(int hours) => hours.clamp(minAutoSyncHours, maxAutoSyncHours);

  /// Syncs every network playlist and guide with automatic sync on whose
  /// last refresh is older than [hours] (3.x `checkAndExecuteAutoSync`;
  /// the caller checks the global switch). Returns the results in order.
  Future<List<IptvImportResult>> syncExpired({required int hours}) async {
    final threshold = now().subtract(Duration(hours: normalizeAutoSyncHours(hours)));
    bool due({required bool remote, required bool auto, DateTime? last}) =>
        remote && auto && last != null && last.isBefore(threshold);
    final results = <IptvImportResult>[];
    for (final playlist in await library.playlists()) {
      if (due(remote: playlist.isRemote, auto: playlist.autoUpdate, last: playlist.lastRefresh)) {
        results.add(await syncPlaylist(playlist));
      }
    }
    for (final source in await library.guideSources()) {
      if (due(remote: source.isRemote, auto: source.autoUpdate, last: source.lastRefresh)) {
        results.add(await syncGuide(source));
      }
    }
    return results;
  }

  // Helpers -----------------------------------------------------------------

  Future<List<int>> _download(Uri url, {Map<String, String> headers = const {}}) async {
    final response = await http.send(LiveRequest.get(site: site, url: url, headers: headers, timeout: downloadTimeout));
    if (!response.isSuccess) throw HttpStatusFailure.of(site, response);
    return response.bytes;
  }

  static File _localFile(String source) {
    final uri = Uri.tryParse(source);
    return uri != null && uri.scheme == 'file' ? File.fromUri(uri) : File(source);
  }

  static final RegExp _ownedCopy = RegExp(r'^playlist_[0-9a-f-]{36}\.(m3u8?|txt|json)$', caseSensitive: false);
  static final RegExp _legacyId = RegExp(r'^[0-9a-f-]+$', caseSensitive: false);

  /// Deletes the copy of [playlist] kept in [playlistDirectory] when no
  /// saved playlist refers to it any more; files elsewhere (3.x kept some
  /// external paths) are never touched.
  Future<void> _deleteOwnedCopy(IptvPlaylist playlist) async {
    if (playlist.isRemote) return;
    final candidate = _localFile(playlist.source).path;
    if (!p.equals(p.dirname(p.absolute(candidate)), p.absolute(playlistDirectory.path))) return;
    final name = p.basename(candidate);
    final legacy =
        _legacyId.hasMatch(playlist.id) &&
        const ['.m3u', '.m3u8', '.txt', '.json'].any((ext) => name == '${playlist.id}$ext');
    if (!_ownedCopy.hasMatch(name) && !legacy) return;
    for (final other in await library.playlists()) {
      if (!other.isRemote && p.equals(p.absolute(_localFile(other.source).path), p.absolute(candidate))) return;
    }
    await _tryDelete(File(candidate));
  }

  static Future<void> _tryDelete(File file) async {
    try {
      if (file.existsSync()) await file.delete();
    } on FileSystemException {
      // Cleanup is best effort; a leftover copy is harmless.
    }
  }

  /// [path]'s last segment without any extension (`a/b.m3u8` → `b`).
  static String baseName(String path) {
    var name = p.basename(path.trim());
    while (p.extension(name).isNotEmpty) {
      name = p.basenameWithoutExtension(name);
    }
    return name;
  }
}
