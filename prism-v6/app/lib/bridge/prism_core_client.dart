import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import '../models/prism_models.dart';
import '../widgets/danmaku_canvas_overlay.dart';

/// Platform entry returned by `listTier1Platforms`.
class PlatformSummary {
  const PlatformSummary({required this.id, required this.name});

  final String id;
  final String name;
}

/// Lightweight room summary returned by popular / search / room detail APIs.
class RoomSummary {
  const RoomSummary({
    required this.platformId,
    required this.roomId,
    required this.title,
    required this.creatorName,
    required this.isLive,
    this.coverUrl,
    this.domain = ContentDomainKind.custom,
    this.aspect = AspectProfile.auto,
    this.contentRating = ContentRating.general,
    this.language,
    this.tags = const [],
    this.metadata = const {},
  });

  final String platformId;
  final String roomId;
  final String title;
  final String creatorName;
  final bool isLive;
  final String? coverUrl;
  final ContentDomainKind domain;
  final AspectProfile aspect;
  final ContentRating contentRating;
  final String? language;
  final List<String> tags;
  final Map<String, String> metadata;

  int get viewerCount =>
      int.tryParse(metadata['viewer_count'] ?? metadata['online'] ?? '') ?? 0;
}

/// Paginated directory / search response.
class LiveRoomPageDto {
  const LiveRoomPageDto({required this.rooms, required this.hasMore});

  final List<RoomSummary> rooms;
  final bool hasMore;
}

/// Playable quality descriptor.
class PlayQualityDto {
  const PlayQualityDto({
    required this.id,
    required this.label,
    required this.sortOrder,
    this.codec,
  });

  final String id;
  final String label;
  final int sortOrder;
  final String? codec;
}

/// Playable CDN line descriptor.
class PlayLineDto {
  const PlayLineDto({
    required this.lineId,
    required this.url,
    required this.format,
    this.codec,
    this.headers = const {},
    this.expiresAtMs,
  });

  final String lineId;
  final String url;
  final String format;
  final String? codec;
  final Map<String, String> headers;
  final int? expiresAtMs;
}

/// Resolved playback qualities and ordered stream lines.
class PlayResolutionDto {
  const PlayResolutionDto({
    required this.platformId,
    required this.roomId,
    required this.appliedQualityId,
    required this.qualities,
    required this.lines,
  });

  final String platformId;
  final String roomId;
  final String appliedQualityId;
  final List<PlayQualityDto> qualities;
  final List<PlayLineDto> lines;
}

/// Playback lease paired with an optional persistent keep-alive handle ID
/// (used by `niconico` seat WS and `fc2live` control WS).
class StreamSessionLeaseDto {
  const StreamSessionLeaseDto({
    required this.resolution,
    required this.keepaliveActive,
    this.handleId,
    this.messageServerUri,
  });

  final int? handleId;
  final PlayResolutionDto resolution;
  final String? messageServerUri;
  final bool keepaliveActive;
}

/// Lightweight telemetry snapshot for an active loopback relay session.
class RelayStatsDto {
  const RelayStatsDto({
    required this.bytesTransferred,
    required this.activeLineId,
    required this.failoverCount,
    this.lastError,
    this.recordingActive = false,
    this.recordingError,
  });

  final int bytesTransferred;
  final String activeLineId;
  final int failoverCount;
  final String? lastError;
  final bool recordingActive;
  final String? recordingError;
}

/// Summary returned by `importBackupBundleJson`.
class BackupImportSummaryDto {
  const BackupImportSummaryDto({
    required this.spacesImported,
    required this.followsImported,
    required this.iptvImported,
    required this.settingsImported,
    this.clientPreferences,
  });

  final int spacesImported;
  final int followsImported;
  final int iptvImported;
  final int settingsImported;
  final Map<String, Object?>? clientPreferences;
}

/// Account session health state mirrored from Rust `CredentialStatus`.
enum AuthSessionStatus { missing, valid, expiringSoon, expired }

/// Data-driven login specification consumed by visible Android WebView / Windows WebView2 sheets.
class AuthLoginSpecDto {
  const AuthLoginSpecDto({
    required this.platformId,
    required this.loginUrl,
    required this.cookieDomains,
    required this.requiredCookieNames,
    required this.successUrlHints,
    required this.userAgent,
    required this.privateModeRequired,
  });

  final String platformId;
  final String loginUrl;
  final List<String> cookieDomains;
  final List<String> requiredCookieNames;
  final List<String> successUrlHints;
  final String userAgent;
  final bool privateModeRequired;
}

/// Non-secret metadata for a stored account session (never carries plaintext cookies).
class AccountSessionMetaDto {
  const AccountSessionMetaDto({
    required this.accountKey,
    required this.platformId,
    required this.profileId,
    required this.status,
    required this.updatedAtMs,
  });

  final String accountKey;
  final String platformId;
  final String profileId;
  final AuthSessionStatus status;
  final int updatedAtMs;
}

/// Structured auth prompt returned when a platform needs login or re-verification.
class AuthChallengeDto {
  const AuthChallengeDto({
    required this.platformId,
    required this.status,
    required this.reason,
    this.loginSpec,
  });

  final String platformId;
  final AuthSessionStatus status;
  final String reason;
  final AuthLoginSpecDto? loginSpec;
}

/// Structured error contract mirrored from Rust `AppError`.
class AppErrorDto implements Exception {
  const AppErrorDto({required this.code, required this.detail});

  final String code;
  final String detail;

  bool get isRetryable => code == 'network' || code == 'rate_limited';
  bool get requiresAuth => code == 'auth_required' || code == 'credential';
  bool get isCancelled => code == 'cancelled';

  @override
  String toString() => 'AppErrorDto($code: $detail)';
}

/// Lightweight acknowledgment returned by optimistic, idempotent mutations.
class MutationAckDto {
  const MutationAckDto({
    required this.id,
    required this.ok,
    required this.updatedAtMs,
  });

  final String id;
  final bool ok;
  final int updatedAtMs;
}

/// Keyset pagination cursor mirrored from Rust `PageCursor`.
class PageCursorDto {
  const PageCursorDto({required this.sortTsMs, required this.tieId});

  final int sortTsMs;
  final String tieId;
}

/// Generic cursor-paginated response mirrored from Rust `CursorPage<T>`.
class CursorPageDto<T> {
  const CursorPageDto({
    required this.items,
    required this.hasMore,
    this.nextCursor,
  });

  final List<T> items;
  final PageCursorDto? nextCursor;
  final bool hasMore;
}

/// Lightweight room identity reference mirrored from Rust `FollowRef`.
class FollowRefDto {
  const FollowRefDto({required this.platformId, required this.roomId});

  final String platformId;
  final String roomId;
}

/// Summary card DTO strictly excluding large metadata blobs while retaining
/// domain, aspect, content rating, and optional cover URL.
class FollowSummaryDto {
  const FollowSummaryDto({
    required this.platformId,
    required this.roomId,
    required this.creatorName,
    required this.title,
    required this.followedAtMs,
    this.coverUrl,
    this.domain = ContentDomainKind.custom,
    this.aspect = AspectProfile.auto,
    this.contentRating = ContentRating.general,
    this.customSpaceId,
  });

  final String platformId;
  final String roomId;
  final String creatorName;
  final String title;
  final String? coverUrl;
  final ContentDomainKind domain;
  final AspectProfile aspect;
  final ContentRating contentRating;
  final String? customSpaceId;
  final int followedAtMs;

  FollowSummaryDto copyWith({
    String? creatorName,
    String? title,
    String? coverUrl,
    ContentDomainKind? domain,
    AspectProfile? aspect,
    ContentRating? contentRating,
    String? customSpaceId,
    bool clearCustomSpaceId = false,
    int? followedAtMs,
  }) {
    return FollowSummaryDto(
      platformId: platformId,
      roomId: roomId,
      creatorName: creatorName ?? this.creatorName,
      title: title ?? this.title,
      coverUrl: coverUrl ?? this.coverUrl,
      domain: domain ?? this.domain,
      aspect: aspect ?? this.aspect,
      contentRating: contentRating ?? this.contentRating,
      customSpaceId: clearCustomSpaceId
          ? null
          : (customSpaceId ?? this.customSpaceId),
      followedAtMs: followedAtMs ?? this.followedAtMs,
    );
  }
}

/// Single room live-status probe snapshot mirrored from Rust `LiveStatusSnapshot`.
class LiveStatusSnapshotDto {
  const LiveStatusSnapshotDto({
    required this.platformId,
    required this.roomId,
    required this.isLive,
    required this.title,
    required this.creatorName,
    required this.viewerCount,
    required this.checkedAtMs,
    this.coverUrl,
    this.error,
  });

  final String platformId;
  final String roomId;
  final bool isLive;
  final String title;
  final String creatorName;
  final int viewerCount;
  final String? coverUrl;
  final int checkedAtMs;
  final AppErrorDto? error;
}

/// Persisted metadata for an installed plugin mirrored from Rust `PluginRecord`.
class PluginRecordDto {
  const PluginRecordDto({
    required this.id,
    required this.name,
    required this.version,
    required this.sha256Hex,
    required this.enabled,
    required this.updatedAtMs,
    this.sourceUrl,
    this.contentRating = ContentRating.general,
    this.manifestJson = '',
    this.scriptSource = '',
    this.authSpec,
  });

  final String id;
  final String name;
  final String version;
  final String sha256Hex;
  final bool enabled;
  final String? sourceUrl;
  final ContentRating contentRating;
  final String manifestJson;
  final String scriptSource;
  final AuthLoginSpecDto? authSpec;
  final int updatedAtMs;
}

/// Complete relay registration config mirrored from Rust `RelayRegisterRequest`.
class RelayRegisterRequestDto {
  const RelayRegisterRequestDto({
    required this.sessionId,
    required this.upstreamUrl,
    required this.site,
    required this.isFlv,
    this.leaseHandleId,
    this.backupUrls = const [],
    this.networkMode = 'direct',
    this.headers = const {},
    this.authToken,
    this.stallTimeoutMs,
    this.minBitrateBps,
    this.expiresAtMs,
    this.leaseLeadMs,
  });

  final String sessionId;
  final int? leaseHandleId;
  final String upstreamUrl;
  final List<String> backupUrls;
  final String site;
  final String networkMode;
  final Map<String, String> headers;
  final bool isFlv;
  final String? authToken;
  final int? stallTimeoutMs;
  final int? minBitrateBps;
  final int? expiresAtMs;
  final int? leaseLeadMs;
}

/// Streaming progress event mirrored from Rust `ProgressEvent`.
class ProgressEventDto {
  const ProgressEventDto({
    required this.taskId,
    required this.stage,
    required this.current,
    required this.total,
    required this.message,
    required this.done,
  });

  final String taskId;
  final String stage;
  final int current;
  final int total;
  final String message;
  final bool done;
}

/// Unified asynchronous backend-to-UI event envelope mirrored from Rust `AppEvent`.
class AppEventDto {
  const AppEventDto({
    required this.kind,
    this.payload = const {},
    this.progress,
  });

  final String kind;
  final Map<String, Object?> payload;
  final ProgressEventDto? progress;
}

/// Space collection DTO mirrored from Rust `SpaceCollection`.
class SpaceCollectionDto {
  const SpaceCollectionDto({
    required this.id,
    required this.name,
    required this.icon,
    this.domains = const [],
    this.pinnedRoomKeys = const [],
    this.requiresNsfwOptIn = false,
  });

  final String id;
  final String name;
  final String icon;
  final List<ContentDomainKind> domains;
  final List<String> pinnedRoomKeys;
  final bool requiresNsfwOptIn;
}

/// Persisted IPTV subscription record mirrored from Rust `IptvSubscriptionRecord`.
class IptvSubscriptionDto {
  const IptvSubscriptionDto({
    required this.id,
    required this.name,
    required this.m3uUrl,
    required this.updatedAtMs,
    this.epgUrl = '',
    this.contentRating = ContentRating.general,
  });

  final String id;
  final String name;
  final String m3uUrl;
  final String epgUrl;
  final ContentRating contentRating;
  final int updatedAtMs;
}

/// Parsed IPTV channel entry mirrored from Rust `IptvChannel`.
class IptvChannelDto {
  const IptvChannelDto({
    required this.id,
    required this.name,
    required this.group,
    required this.streamUrl,
    this.tvgId,
    this.logoUrl,
    this.contentRating = ContentRating.general,
  });

  final String id;
  final String name;
  final String group;
  final String streamUrl;
  final String? tvgId;
  final String? logoUrl;
  final ContentRating contentRating;
}

/// Conditional-GET result returned by `fetchIptvM3u`.
class IptvFetchResultDto {
  const IptvFetchResultDto({
    required this.notModified,
    this.etag,
    this.channels = const [],
    this.epgUrls = const [],
  });

  final bool notModified;
  final String? etag;
  final List<IptvChannelDto> channels;
  final List<String> epgUrls;
}

/// XMLTV programme descriptor mirrored from Rust `EpgProgramme`.
class EpgProgrammeDto {
  const EpgProgrammeDto({
    required this.channelId,
    required this.title,
    required this.startKey,
    required this.stopKey,
    this.description,
  });

  final String channelId;
  final String title;
  final String? description;
  final int startKey;
  final int stopKey;
}

/// Resolved `(now, next)` XMLTV programme pair for a single channel ID.
class EpgNowNextEntryDto {
  const EpgNowNextEntryDto({required this.channelId, this.now, this.next});

  final String channelId;
  final EpgProgrammeDto? now;
  final EpgProgrammeDto? next;
}

/// Watch history record mirrored from Rust `WatchHistoryEntry`.
class WatchHistoryEntryDto {
  const WatchHistoryEntryDto({
    required this.id,
    required this.platformId,
    required this.roomId,
    required this.title,
    required this.creatorName,
    required this.watchedAtMs,
    this.durationSecs = 0,
  });

  final String id;
  final String platformId;
  final String roomId;
  final String title;
  final String creatorName;
  final int watchedAtMs;
  final int durationSecs;
}

class LocalProxyCandidateDto {
  const LocalProxyCandidateDto({
    required this.name,
    required this.scheme,
    required this.host,
    required this.port,
    required this.proxyUrl,
    required this.rttMs,
    this.clashApiUrl,
  });

  final String name;
  final String scheme;
  final String host;
  final int port;
  final String proxyUrl;
  final int rttMs;
  final String? clashApiUrl;
}

class ProxySubscriptionNodeDto {
  const ProxySubscriptionNodeDto({
    required this.name,
    required this.protocol,
    required this.host,
    required this.port,
    required this.rawUri,
    this.rttMs,
  });

  final String name;
  final String protocol;
  final String host;
  final int port;
  final String rawUri;
  final int? rttMs;

  Map<String, Object?> toJson() => {
    'name': name,
    'protocol': protocol,
    'host': host,
    'port': port,
    'raw_uri': rawUri,
    'rtt_ms': rttMs,
  };
}

/// 1:1 Dart interface matching `crates/prism-ffi/src/lib.rs` and `src/rpc.rs`.
/// Implemented by [FfiPrismCoreClient] (multi-isolate background `dart:ffi` pool
/// talking to `libprism_ffi.so` / `prism_ffi.dll`) and [StubPrismCoreClient]
/// (in-memory preview / widget-test implementation).
abstract class PrismCoreClient {
  Future<String> initCore();
  Future<void> onAppPause();
  Future<void> onAppResume();
  Future<MutationAckDto> onAppShutdown();
  Future<void> dispose();

  // --- Cancellation, Proxy & Unified Event Bus ---
  Stream<AppEventDto> events();
  Future<bool> cancelRequest(String requestId);
  Future<int> cancelAllRequests();
  Future<MutationAckDto> setNetworkProxy(
    String? defaultProxy, {
    String routingMode = 'smart_split',
  });
  Future<List<LocalProxyCandidateDto>> probeLocalProxies();
  Future<List<ProxySubscriptionNodeDto>> parseProxySubscription(String raw);
  Future<List<ProxySubscriptionNodeDto>> fetchProxySubscription(
    String url, {
    String? requestId,
  });
  Future<List<ProxySubscriptionNodeDto>> probeProxyNodes(
    List<ProxySubscriptionNodeDto> nodes, {
    int timeoutMs = 1800,
  });

  // --- Discovery, Batch Probe & Room Metadata ---
  Future<List<PlatformSummary>> listPlatforms();
  Future<LiveRoomPageDto> fetchPopular(
    String platformId, {
    int page = 1,
    int pageSize = 20,
    bool includePrivate = false,
    String? requestId,
  });
  Future<LiveRoomPageDto> searchRooms(
    String platformId,
    String keyword, {
    int page = 1,
    bool includePrivate = false,
    String? requestId,
  });
  Future<LiveRoomPageDto> searchAllPlatforms(
    String keyword, {
    List<String> platforms = const [],
    int page = 1,
    bool includePrivate = false,
    int maxConcurrency = 4,
    String? requestId,
  });
  Future<RoomSummary> fetchRoomDetail(
    String platformId,
    String roomId, {
    bool includePrivate = false,
    bool isTvMode = false,
    String? requestId,
  });
  Future<List<LiveStatusSnapshotDto>> checkLiveBatch(
    List<FollowRefDto> targets, {
    int maxConcurrency = 4,
    String? requestId,
  });

  // --- Spaces & Content Filter Policy ---
  Future<List<SpaceCollectionDto>> listSpaces({
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  });
  Future<MutationAckDto> upsertSpace(
    SpaceCollectionDto space, {
    int sortOrder = 0,
  });
  Future<MutationAckDto> deleteSpace(String id);
  Future<ContentFilterPolicy> getContentFilterPolicy();
  Future<MutationAckDto> setContentFilterPolicy(ContentFilterPolicy policy);

  // --- Optimistic Store CRUD (Summary/Detail Separated) ---
  Future<CursorPageDto<FollowSummaryDto>> listFollowsSummaryPage({
    String? customSpaceId,
    PageCursorDto? cursor,
    int limit = 30,
    bool includePrivate = false,
    bool isTvMode = false,
  });
  Future<MutationAckDto> upsertFollow(
    FollowSummaryDto follow, {
    ContentDomainKind? domain,
    AspectProfile? aspect,
    ContentRating? contentRating,
  });
  Future<MutationAckDto> removeFollow(String platformId, String roomId);
  Future<MutationAckDto> moveFollowsToSpace(
    List<FollowRefDto> targets,
    String? customSpaceId,
  );
  Future<MutationAckDto> recordHistory(WatchHistoryEntryDto entry);
  Future<CursorPageDto<WatchHistoryEntryDto>> listHistoryPage({
    PageCursorDto? cursor,
    int limit = 30,
  });
  Future<MutationAckDto> deleteHistory(String id);
  Future<MutationAckDto> clearHistory();
  Future<String> exportFollowsJson({
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  });
  Future<String> exportBackupBundleJson({
    ContentFilterPolicy? policy,
    bool isTvMode = false,
    Map<String, Object?>? clientPreferences,
  });
  Future<BackupImportSummaryDto> importBackupBundleJson(
    String rawJson, {
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  });
  Future<({int imported, int skipped})> importV5FollowsChannel(
    String jsonPayload, {
    String taskId = 'import_v5',
    String? requestId,
  });

  // --- IPTV & XMLTV EPG ---
  Future<List<IptvSubscriptionDto>> listIptvSubscriptions({
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  });
  Future<MutationAckDto> upsertIptvSubscription(
    IptvSubscriptionDto subscription,
  );
  Future<MutationAckDto> deleteIptvSubscription(String id);
  Future<IptvFetchResultDto> fetchIptvM3u(
    String url, {
    String? etag,
    ContentFilterPolicy? policy,
    bool isTvMode = false,
    String? requestId,
  });
  Future<List<EpgNowNextEntryDto>> fetchIptvEpg(
    String url,
    List<String> channelIds,
    int nowKey, {
    String? requestId,
  });
  Future<List<IptvChannelDto>> parseM3uFiltered(
    String content, {
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  });
  Future<({List<IptvChannelDto> channels, List<String> epgUrls})>
  parseM3uPlaylistFiltered(
    String content, {
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  });
  Future<({EpgProgrammeDto? now, EpgProgrammeDto? next})> parseXmltvNowNext(
    String xml,
    String channelId,
    int nowKey,
  );

  // --- Plugins ---
  Future<List<PluginRecordDto>> listPlugins({
    bool includePrivate = false,
    bool isTvMode = false,
  });
  Future<List<PluginRecordDto>> loadPluginsFromStore({
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  });
  Future<PluginRecordDto> installPluginBundle(
    String manifestJson,
    Uint8List scriptBytes, {
    List<String> trustedPubkeysHex = const [],
    bool allowUnsignedLocalDev = false,
    String? sourceUrl,
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  });
  Future<MutationAckDto> upsertPlugin(
    PluginRecordDto plugin, {
    ContentRating contentRating = ContentRating.general,
  });
  Future<MutationAckDto> setPluginEnabled(
    String id,
    bool enabled, {
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  });
  Future<MutationAckDto> deletePlugin(String id);
  Future<String> probePlugin(
    String manifestJson,
    Uint8List scriptBytes,
    String roomId, {
    List<String> trustedPubkeysHex = const [],
    bool allowUnsignedLocalDev = false,
    ContentFilterPolicy? policy,
    bool isTvMode = false,
    String? requestId,
  });

  // --- Playback Leases & Loopback Relay ---
  Future<PlayResolutionDto> fetchPlayResolution(
    String platformId,
    String roomId, {
    String? qualityId,
    bool includePrivate = false,
    bool isTvMode = false,
    String? requestId,
  });
  Future<StreamSessionLeaseDto> openStreamSession(
    String platformId,
    String roomId, {
    String? qualityId,
    bool includePrivate = false,
    bool isTvMode = false,
  });
  Future<bool> isStreamSessionAlive(int handleId);
  Future<String?> streamSessionLastError(int handleId);
  Future<bool> closeStreamSession(int handleId);
  Future<int> connectDanmakuFromLease(
    int handleId, {
    int chatCap = 512,
    int priorityCap = 128,
    int dedupWindow = 256,
  });

  /// Registers an upstream live stream on the Rust loopback relay and returns
  /// the authenticated `http://127.0.0.1:<port>/stream/<id>?token=...` URL.
  Future<String> registerRelaySession({
    required String sessionId,
    required String upstreamUrl,
    required String site,
    required bool isFlv,
    String? authToken,
    Map<String, String> headers = const {},
  });

  /// Registers a relay session bound to an active keep-alive lease so dynamic
  /// path-scoped cookies (e.g. `niconico` CloudFront media cookies) resolve per request.
  Future<String> registerRelayForLease({
    required String sessionId,
    required int leaseHandleId,
    required String upstreamUrl,
    required String site,
    required bool isFlv,
    List<String> backupUrls = const [],
    Map<String, String> headers = const {},
    String? authToken,
    int? stallTimeoutMs,
  });

  Future<String> registerRelayWithConfig(RelayRegisterRequestDto request);
  Future<bool> switchRelayRoute({
    required String sessionId,
    required String upstreamUrl,
    List<String> backupUrls = const [],
    Map<String, String> headers = const {},
    int? expiresAtMs,
  });
  Future<bool> relayUnregisterSession(String sessionId);
  Future<List<String>> listActiveRecordings();

  Future<RelayStatsDto?> getRelayStats(String sessionId);

  Future<bool> startZeroCopyRecord({
    required String sessionId,
    required String outputDir,
    required String filePrefix,
    int maxSliceDurationSecs = 0,
    int maxSliceBytes = 0,
  });

  Future<bool> stopZeroCopyRecord(String sessionId);
  Future<bool> isRelayRecording(String sessionId);

  // --- Live Danmaku ---
  Future<int> connectLiveDanmaku(
    String platformId,
    String roomId, {
    int chatCap = 512,
    int priorityCap = 128,
    int dedupWindow = 256,
  });
  Future<bool> closeDanmakuSession(int sessionId);
  Future<String?> getDanmakuLastError(int sessionId);

  /// Pulls a single prioritized frame batch from Rust `DanmakuPipeline`.
  List<DanmakuItem> drainDanmakuFrame(int sessionId, {int maxBatch = 6});
  Future<List<DanmakuItem>> decodeDanmakuPacket(
    String platformId,
    Uint8List packet,
  );

  // --- Encrypted Account Vault & Visible WebView Auth ---
  Future<void> configureAuthVault(String dbPath, String masterKeyHex);
  Future<AuthLoginSpecDto?> getAuthLoginSpec(String platformId);
  Future<void> setAuthCookie(
    String platformId,
    String rawCookie, {
    String? profileId,
  });
  Future<int> importNetscapeCookies(
    String platformId,
    String cookiesTxt, {
    String? extraDomain,
    String? profileId,
  });
  Future<List<AccountSessionMetaDto>> listAuthSessions();
  Future<bool> deleteAuthSession(String platformId, {String? profileId});
  Future<AuthSessionStatus> getAuthStatus(
    String platformId, {
    String? profileId,
  });
  Future<AuthChallengeDto> getAuthChallenge(String platformId, String reason);
  Future<MutationAckDto> setAppSecret(String key, String value);
  Future<String?> getAppSecret(String key);
  Future<bool> deleteAppSecret(String key);

  // --- Utilities & Scene Presets ---
  Future<({String platformId, String roomId})?> resolveLiveInput(String raw);
  Future<Map<String, Object?>> resolveScenePreset(
    String category, {
    List<String> tags = const [],
    AspectProfile aspect = AspectProfile.auto,
  });
  Future<({int imported, int skipped})> importV5FollowsJson(
    String jsonPayload, {
    String? dbPath,
  });
  Future<bool> verifyPluginBundle(
    String manifestJson,
    Uint8List scriptBytes, {
    List<String> trustedPubkeysHex = const [],
    bool allowUnsignedLocalDev = false,
    bool allowPrivate = false,
    bool isTvMode = false,
  });
}

/// Zero-dependency in-memory implementation used for UI previews & widget tests
/// when running without a compiled `libprism_ffi` native library.
class StubPrismCoreClient implements PrismCoreClient {
  static const List<SpaceCollectionDto> _builtinSpaces = [
    SpaceCollectionDto(id: 'all', name: '全部关注', icon: 'sparkles'),
    SpaceCollectionDto(
      id: 'travel',
      name: '旅行与慢直播',
      icon: 'compass',
      domains: [ContentDomainKind.travelOutdoor, ContentDomainKind.slowLive],
    ),
    SpaceCollectionDto(
      id: 'music_stage',
      name: '音乐与舞台',
      icon: 'music',
      domains: [
        ContentDomainKind.musicPerformance,
        ContentDomainKind.danceStage,
        ContentDomainKind.talkPodcast,
      ],
    ),
    SpaceCollectionDto(
      id: 'gaming',
      name: '游戏赛事',
      icon: 'gamepad',
      domains: [ContentDomainKind.gamingEsports],
    ),
    SpaceCollectionDto(
      id: 'tv',
      name: '电视频道',
      icon: 'tv',
      domains: [ContentDomainKind.liveTv],
    ),
  ];

  final Set<String> _recordingSessions = <String>{};
  final Set<int> _openLeases = <int>{};
  final Map<String, AccountSessionMetaDto> _sessions = {};
  final Map<String, FollowSummaryDto> _follows = {};
  final Map<String, PluginRecordDto> _plugins = {};
  final Map<String, SpaceCollectionDto> _spaces = {};
  final Map<String, IptvSubscriptionDto> _iptvSubs = {};
  final List<WatchHistoryEntryDto> _history = [];
  ContentFilterPolicy _policy = const ContentFilterPolicy();
  final StreamController<AppEventDto> _eventController =
      StreamController<AppEventDto>.broadcast();
  int _nextId = 1;

  @override
  Future<String> initCore() async => '6.0.0-alpha.1 (stub)';

  @override
  Future<void> onAppPause() async {}

  @override
  Future<void> onAppResume() async {}

  @override
  Future<MutationAckDto> onAppShutdown() async {
    _openLeases.clear();
    _recordingSessions.clear();
    return MutationAckDto(
      id: 'app_shutdown',
      ok: true,
      updatedAtMs: DateTime.now().millisecondsSinceEpoch,
    );
  }

  @override
  Future<void> dispose() async {
    await _eventController.close();
  }

  @override
  Stream<AppEventDto> events() => _eventController.stream;

  @override
  Future<bool> cancelRequest(String requestId) async => false;

  @override
  Future<int> cancelAllRequests() async => 0;

  @override
  Future<MutationAckDto> setNetworkProxy(
    String? defaultProxy, {
    String routingMode = 'smart_split',
  }) async => MutationAckDto(
    id: 'network_proxy',
    ok: true,
    updatedAtMs: DateTime.now().millisecondsSinceEpoch,
  );

  @override
  Future<List<LocalProxyCandidateDto>> probeLocalProxies() async => const [];

  @override
  Future<List<ProxySubscriptionNodeDto>> parseProxySubscription(
    String raw,
  ) async {
    final nodes = <ProxySubscriptionNodeDto>[];
    for (final line in raw.split(RegExp(r'\r?\n'))) {
      final t = line.trim();
      final idx = t.indexOf('://');
      if (idx <= 0) continue;
      final proto = t.substring(0, idx).toLowerCase();
      final rest = t.substring(idx + 3);
      final hashIdx = rest.indexOf('#');
      final name = hashIdx >= 0
          ? Uri.decodeComponent(rest.substring(hashIdx + 1)).trim()
          : proto.toUpperCase();
      final main = hashIdx >= 0 ? rest.substring(0, hashIdx) : rest;
      final atIdx = main.lastIndexOf('@');
      final hostPort = (atIdx >= 0 ? main.substring(atIdx + 1) : main)
          .split('?')
          .first
          .split('/')
          .first;
      final colon = hostPort.lastIndexOf(':');
      if (colon <= 0) continue;
      final host = hostPort.substring(0, colon);
      final port = int.tryParse(hostPort.substring(colon + 1)) ?? 0;
      if (host.isEmpty || port <= 0) continue;
      nodes.add(
        ProxySubscriptionNodeDto(
          name: name.isEmpty ? '$host:$port' : name,
          protocol: proto,
          host: host,
          port: port,
          rawUri: t,
        ),
      );
    }
    return nodes;
  }

  @override
  Future<List<ProxySubscriptionNodeDto>> fetchProxySubscription(
    String url, {
    String? requestId,
  }) async => const [];

  final Map<String, String> _appSecrets = <String, String>{};

  @override
  Future<MutationAckDto> setAppSecret(String key, String value) async {
    final trimmed = value.trim();
    if (trimmed.isEmpty) {
      _appSecrets.remove(key);
    } else {
      _appSecrets[key] = trimmed;
    }
    return MutationAckDto(
      id: key,
      ok: true,
      updatedAtMs: DateTime.now().millisecondsSinceEpoch,
    );
  }

  @override
  Future<String?> getAppSecret(String key) async => _appSecrets[key];

  @override
  Future<bool> deleteAppSecret(String key) async =>
      _appSecrets.remove(key) != null;

  @override
  Future<List<ProxySubscriptionNodeDto>> probeProxyNodes(
    List<ProxySubscriptionNodeDto> nodes, {
    int timeoutMs = 1800,
  }) async => nodes;

  @override
  Future<List<PlatformSummary>> listPlatforms() async => const [
    PlatformSummary(id: 'bilibili', name: 'Bilibili'),
    PlatformSummary(id: 'douyu', name: '斗鱼'),
    PlatformSummary(id: 'huya', name: '虎牙'),
    PlatformSummary(id: 'douyin', name: '抖音'),
    PlatformSummary(id: 'twitch', name: 'Twitch'),
    PlatformSummary(id: 'youtube', name: 'YouTube'),
  ];

  @override
  Future<LiveRoomPageDto> fetchPopular(
    String platformId, {
    int page = 1,
    int pageSize = 20,
    bool includePrivate = false,
    String? requestId,
  }) async => const LiveRoomPageDto(rooms: [], hasMore: false);

  @override
  Future<LiveRoomPageDto> searchRooms(
    String platformId,
    String keyword, {
    int page = 1,
    bool includePrivate = false,
    String? requestId,
  }) async => const LiveRoomPageDto(rooms: [], hasMore: false);

  @override
  Future<LiveRoomPageDto> searchAllPlatforms(
    String keyword, {
    List<String> platforms = const [],
    int page = 1,
    bool includePrivate = false,
    int maxConcurrency = 4,
    String? requestId,
  }) async => const LiveRoomPageDto(rooms: [], hasMore: false);

  @override
  Future<RoomSummary> fetchRoomDetail(
    String platformId,
    String roomId, {
    bool includePrivate = false,
    bool isTvMode = false,
    String? requestId,
  }) async {
    final saved = _follows['$platformId:$roomId'];
    return RoomSummary(
      platformId: platformId,
      roomId: roomId,
      title: saved?.title ?? '$platformId:$roomId',
      creatorName: saved?.creatorName ?? roomId,
      coverUrl: saved?.coverUrl,
      domain: saved?.domain ?? ContentDomainKind.custom,
      aspect: saved?.aspect ?? AspectProfile.auto,
      contentRating: saved?.contentRating ?? ContentRating.general,
      isLive: saved != null,
    );
  }

  @override
  Future<List<LiveStatusSnapshotDto>> checkLiveBatch(
    List<FollowRefDto> targets, {
    int maxConcurrency = 4,
    String? requestId,
  }) async {
    final now = DateTime.now().millisecondsSinceEpoch;
    _eventController.add(
      AppEventDto(
        kind: 'task_progress',
        progress: ProgressEventDto(
          taskId: requestId ?? 'check_live_batch',
          stage: 'completed',
          current: targets.length,
          total: targets.length,
          message: '探活完成：${targets.length}/${targets.length}',
          done: true,
        ),
      ),
    );
    return targets.map((t) {
      final saved = _follows['${t.platformId}:${t.roomId}'];
      return LiveStatusSnapshotDto(
        platformId: t.platformId,
        roomId: t.roomId,
        isLive: saved != null,
        title: saved?.title ?? '${t.platformId}:${t.roomId}',
        creatorName: saved?.creatorName ?? t.roomId,
        coverUrl: saved?.coverUrl,
        viewerCount: 0,
        checkedAtMs: now,
      );
    }).toList();
  }

  @override
  Future<List<SpaceCollectionDto>> listSpaces({
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  }) async {
    final eff = policy ?? _policy;
    final allowPrivate = eff.allowNsfw && !(isTvMode && eff.tvSafeLock);
    final merged = <String, SpaceCollectionDto>{
      for (final s in _builtinSpaces) s.id: s,
      ..._spaces,
    };
    return merged.values
        .where((s) => allowPrivate || !s.requiresNsfwOptIn)
        .toList(growable: false);
  }

  @override
  Future<MutationAckDto> upsertSpace(
    SpaceCollectionDto space, {
    int sortOrder = 0,
  }) async {
    _spaces[space.id] = space;
    return MutationAckDto(
      id: space.id,
      ok: true,
      updatedAtMs: DateTime.now().millisecondsSinceEpoch,
    );
  }

  @override
  Future<MutationAckDto> deleteSpace(String id) async => MutationAckDto(
    id: id,
    ok: _spaces.remove(id) != null,
    updatedAtMs: DateTime.now().millisecondsSinceEpoch,
  );

  @override
  Future<ContentFilterPolicy> getContentFilterPolicy() async => _policy;

  @override
  Future<MutationAckDto> setContentFilterPolicy(
    ContentFilterPolicy policy,
  ) async {
    _policy = policy;
    return MutationAckDto(
      id: 'content_filter_policy',
      ok: true,
      updatedAtMs: DateTime.now().millisecondsSinceEpoch,
    );
  }

  @override
  Future<CursorPageDto<FollowSummaryDto>> listFollowsSummaryPage({
    String? customSpaceId,
    PageCursorDto? cursor,
    int limit = 30,
    bool includePrivate = false,
    bool isTvMode = false,
  }) async {
    final policy = ContentFilterPolicy(allowNsfw: includePrivate);
    final sorted =
        _follows.values
            .where(
              (f) =>
                  (customSpaceId == null || f.customSpaceId == customSpaceId) &&
                  policy.allows(f.contentRating, isTvMode: isTvMode),
            )
            .toList()
          ..sort((a, b) {
            final tsCmp = b.followedAtMs.compareTo(a.followedAtMs);
            if (tsCmp != 0) return tsCmp;
            return '${b.platformId}:${b.roomId}'.compareTo(
              '${a.platformId}:${a.roomId}',
            );
          });

    final afterCursor = cursor == null
        ? sorted
        : sorted.where((f) {
            if (f.followedAtMs < cursor.sortTsMs) return true;
            if (f.followedAtMs > cursor.sortTsMs) return false;
            return '${f.platformId}:${f.roomId}'.compareTo(cursor.tieId) < 0;
          }).toList();

    final clamped = limit.clamp(1, 200);
    final items = afterCursor.take(clamped).toList();
    final hasMore = afterCursor.length > items.length;
    final nextCursor = hasMore && items.isNotEmpty
        ? PageCursorDto(
            sortTsMs: items.last.followedAtMs,
            tieId: '${items.last.platformId}:${items.last.roomId}',
          )
        : null;
    return CursorPageDto(
      items: items,
      nextCursor: nextCursor,
      hasMore: hasMore,
    );
  }

  @override
  Future<MutationAckDto> upsertFollow(
    FollowSummaryDto follow, {
    ContentDomainKind? domain,
    AspectProfile? aspect,
    ContentRating? contentRating,
  }) async {
    final key = '${follow.platformId}:${follow.roomId}';
    _follows[key] = follow.copyWith(
      domain: domain ?? follow.domain,
      aspect: aspect ?? follow.aspect,
      contentRating: contentRating ?? follow.contentRating,
    );
    return MutationAckDto(id: key, ok: true, updatedAtMs: follow.followedAtMs);
  }

  @override
  Future<MutationAckDto> removeFollow(String platformId, String roomId) async {
    final key = '$platformId:$roomId';
    return MutationAckDto(
      id: key,
      ok: _follows.remove(key) != null,
      updatedAtMs: DateTime.now().millisecondsSinceEpoch,
    );
  }

  @override
  Future<MutationAckDto> moveFollowsToSpace(
    List<FollowRefDto> targets,
    String? customSpaceId,
  ) async {
    var moved = 0;
    for (final t in targets) {
      final key = '${t.platformId}:${t.roomId}';
      final prev = _follows[key];
      if (prev != null) {
        _follows[key] = prev.copyWith(
          customSpaceId: customSpaceId,
          clearCustomSpaceId: customSpaceId == null,
        );
        moved++;
      }
    }
    return MutationAckDto(
      id: customSpaceId ?? 'unassigned',
      ok: moved > 0 || targets.isEmpty,
      updatedAtMs: DateTime.now().millisecondsSinceEpoch,
    );
  }

  @override
  Future<MutationAckDto> recordHistory(WatchHistoryEntryDto entry) async {
    _history.removeWhere(
      (e) =>
          e.id == entry.id ||
          (e.platformId == entry.platformId && e.roomId == entry.roomId),
    );
    _history.insert(0, entry);
    _history.sort((a, b) {
      final tsCmp = b.watchedAtMs.compareTo(a.watchedAtMs);
      return tsCmp != 0 ? tsCmp : b.id.compareTo(a.id);
    });
    return MutationAckDto(
      id: entry.id,
      ok: true,
      updatedAtMs: entry.watchedAtMs,
    );
  }

  @override
  Future<CursorPageDto<WatchHistoryEntryDto>> listHistoryPage({
    PageCursorDto? cursor,
    int limit = 30,
  }) async {
    final afterCursor = cursor == null
        ? _history
        : _history.where((h) {
            if (h.watchedAtMs < cursor.sortTsMs) return true;
            if (h.watchedAtMs > cursor.sortTsMs) return false;
            return h.id.compareTo(cursor.tieId) < 0;
          }).toList();
    final clamped = limit.clamp(1, 200);
    final items = afterCursor.take(clamped).toList();
    final hasMore = afterCursor.length > items.length;
    final nextCursor = hasMore && items.isNotEmpty
        ? PageCursorDto(sortTsMs: items.last.watchedAtMs, tieId: items.last.id)
        : null;
    return CursorPageDto(
      items: items,
      nextCursor: nextCursor,
      hasMore: hasMore,
    );
  }

  @override
  Future<MutationAckDto> deleteHistory(String id) async {
    final before = _history.length;
    _history.removeWhere((e) => e.id == id);
    return MutationAckDto(
      id: id,
      ok: _history.length < before,
      updatedAtMs: DateTime.now().millisecondsSinceEpoch,
    );
  }

  @override
  Future<MutationAckDto> clearHistory() async {
    _history.clear();
    return MutationAckDto(
      id: 'watch_history',
      ok: true,
      updatedAtMs: DateTime.now().millisecondsSinceEpoch,
    );
  }

  @override
  Future<String> exportFollowsJson({
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  }) async {
    final eff = policy ?? _policy;
    final items = _follows.values
        .where((f) => eff.allows(f.contentRating, isTvMode: isTvMode))
        .map(
          (f) => {
            'platform_id': f.platformId,
            'room_id': f.roomId,
            'creator_name': f.creatorName,
            'title': f.title,
            'cover_url': f.coverUrl,
            'custom_space_id': f.customSpaceId,
            'followed_at_ms': f.followedAtMs,
          },
        )
        .toList();
    return jsonEncode(items);
  }

  @override
  Future<String> exportBackupBundleJson({
    ContentFilterPolicy? policy,
    bool isTvMode = false,
    Map<String, Object?>? clientPreferences,
  }) async {
    final eff = policy ?? _policy;
    final spaces = await listSpaces(policy: eff, isTvMode: isTvMode);
    final follows = _follows.values
        .where((f) => eff.allows(f.contentRating, isTvMode: isTvMode))
        .map(
          (f) => {
            'platform_id': f.platformId,
            'room_id': f.roomId,
            'creator_name': f.creatorName,
            'title': f.title,
            'cover_url': f.coverUrl,
            'custom_space_id': f.customSpaceId,
            'followed_at_ms': f.followedAtMs,
          },
        )
        .toList();
    final iptv = _iptvSubs.values
        .where((s) => eff.allows(s.contentRating, isTvMode: isTvMode))
        .map(
          (s) => {
            'id': s.id,
            'name': s.name,
            'm3u_url': s.m3uUrl,
            'epg_url': s.epgUrl,
            'updated_at_ms': s.updatedAtMs,
          },
        )
        .toList();
    return jsonEncode({
      'bundle_version': 2,
      'exported_at_ms': DateTime.now().millisecondsSinceEpoch,
      'spaces': [
        for (final s in spaces)
          {
            'id': s.id,
            'name': s.name,
            'icon': s.icon,
            'pinned_room_keys': s.pinnedRoomKeys,
            'requires_nsfw_opt_in': s.requiresNsfwOptIn,
          },
      ],
      'follows': follows,
      'iptv_subscriptions': iptv,
      if (clientPreferences != null) 'client_preferences': clientPreferences,
    });
  }

  @override
  Future<BackupImportSummaryDto> importBackupBundleJson(
    String rawJson, {
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  }) async {
    final decoded = jsonDecode(rawJson);
    if (decoded is List) {
      final rep = await importV5FollowsJson(rawJson);
      return BackupImportSummaryDto(
        spacesImported: 0,
        followsImported: rep.imported,
        iptvImported: 0,
        settingsImported: 0,
      );
    }
    if (decoded is! Map) {
      throw const AppErrorDto(
        code: 'validation',
        detail: 'invalid backup JSON',
      );
    }
    var spacesCount = 0;
    var followsCount = 0;
    var iptvCount = 0;
    final rawSpaces = decoded['spaces'];
    if (rawSpaces is List) {
      for (final s in rawSpaces.whereType<Map>()) {
        final id = s['id']?.toString() ?? '';
        final name = s['name']?.toString() ?? '';
        if (id.isNotEmpty && name.isNotEmpty) {
          await upsertSpace(
            SpaceCollectionDto(
              id: id,
              name: name,
              icon: s['icon']?.toString() ?? 'folder',
            ),
          );
          spacesCount++;
        }
      }
    }
    final rawFollows = decoded['follows'] ?? decoded['favorite'];
    if (rawFollows is List) {
      final rep = await importV5FollowsJson(jsonEncode(rawFollows));
      followsCount = rep.imported;
    }
    final rawIptv = decoded['iptv_subscriptions'];
    if (rawIptv is List) {
      for (final sub in rawIptv.whereType<Map>()) {
        final id = sub['id']?.toString() ?? '';
        final url = sub['m3u_url']?.toString() ?? '';
        if (id.isNotEmpty && url.isNotEmpty) {
          await upsertIptvSubscription(
            IptvSubscriptionDto(
              id: id,
              name: sub['name']?.toString() ?? id,
              m3uUrl: url,
              epgUrl: sub['epg_url']?.toString() ?? '',
              updatedAtMs:
                  (sub['updated_at_ms'] as num?)?.toInt() ??
                  DateTime.now().millisecondsSinceEpoch,
            ),
          );
          iptvCount++;
        }
      }
    }
    final rawPrefs = decoded['client_preferences'];
    return BackupImportSummaryDto(
      spacesImported: spacesCount,
      followsImported: followsCount,
      iptvImported: iptvCount,
      settingsImported: 0,
      clientPreferences: rawPrefs is Map
          ? rawPrefs.map((k, v) => MapEntry(k.toString(), v))
          : null,
    );
  }

  @override
  Future<({int imported, int skipped})> importV5FollowsChannel(
    String jsonPayload, {
    String taskId = 'import_v5',
    String? requestId,
  }) async {
    final report = await importV5FollowsJson(jsonPayload);
    _eventController.add(
      AppEventDto(
        kind: 'task_progress',
        progress: ProgressEventDto(
          taskId: taskId,
          stage: 'completed',
          current: report.imported + report.skipped,
          total: report.imported + report.skipped,
          message: '导入完成：${report.imported} 成功，${report.skipped} 跳过',
          done: true,
        ),
      ),
    );
    return report;
  }

  @override
  Future<List<IptvSubscriptionDto>> listIptvSubscriptions({
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  }) async => List.unmodifiable(_iptvSubs.values);

  @override
  Future<MutationAckDto> upsertIptvSubscription(
    IptvSubscriptionDto subscription,
  ) async {
    _iptvSubs[subscription.id] = subscription;
    return MutationAckDto(
      id: subscription.id,
      ok: true,
      updatedAtMs: subscription.updatedAtMs,
    );
  }

  @override
  Future<MutationAckDto> deleteIptvSubscription(String id) async =>
      MutationAckDto(
        id: id,
        ok: _iptvSubs.remove(id) != null,
        updatedAtMs: DateTime.now().millisecondsSinceEpoch,
      );

  @override
  Future<IptvFetchResultDto> fetchIptvM3u(
    String url, {
    String? etag,
    ContentFilterPolicy? policy,
    bool isTvMode = false,
    String? requestId,
  }) async => const IptvFetchResultDto(notModified: false, channels: []);

  @override
  Future<List<EpgNowNextEntryDto>> fetchIptvEpg(
    String url,
    List<String> channelIds,
    int nowKey, {
    String? requestId,
  }) async => const [];

  @override
  Future<List<IptvChannelDto>> parseM3uFiltered(
    String content, {
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  }) async => (await parseM3uPlaylistFiltered(
    content,
    policy: policy,
    isTvMode: isTvMode,
  )).channels;

  @override
  Future<({List<IptvChannelDto> channels, List<String> epgUrls})>
  parseM3uPlaylistFiltered(
    String content, {
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  }) async {
    final epgUrls = <String>[];
    final channels = <IptvChannelDto>[];
    String? pendingName;
    var pendingGroup = '默认频道';
    String? pendingTvgId;
    for (final rawLine in content.split('\n')) {
      final line = rawLine.trim();
      if (line.isEmpty) continue;
      if (line.startsWith('#EXTM3U')) {
        for (final m in RegExp(
          r'''(?:x-tvg-url|url-tvg|tvg-url)=["']([^"']+)["']''',
          caseSensitive: false,
        ).allMatches(line)) {
          for (final part in m.group(1)!.split(',')) {
            final u = part.trim();
            if ((u.startsWith('http://') || u.startsWith('https://')) &&
                !epgUrls.contains(u)) {
              epgUrls.add(u);
            }
          }
        }
        continue;
      }
      if (line.startsWith('#EXTINF:')) {
        final commaIdx = line.lastIndexOf(',');
        pendingName = commaIdx >= 0 ? line.substring(commaIdx + 1).trim() : '';
        final gm = RegExp(
          r'''group-title=["']([^"']+)["']''',
          caseSensitive: false,
        ).firstMatch(line);
        pendingGroup = gm?.group(1)?.trim() ?? '默认频道';
        final tm = RegExp(
          r'''tvg-id=["']([^"']+)["']''',
          caseSensitive: false,
        ).firstMatch(line);
        pendingTvgId = tm?.group(1)?.trim();
        continue;
      }
      if (line.startsWith('#')) continue;
      channels.add(
        IptvChannelDto(
          id: pendingTvgId ?? 'ch_${channels.length + 1}',
          name: (pendingName?.isNotEmpty ?? false)
              ? pendingName!
              : 'Channel ${channels.length + 1}',
          group: pendingGroup,
          tvgId: pendingTvgId,
          streamUrl: line,
        ),
      );
      pendingName = null;
      pendingTvgId = null;
    }
    return (channels: channels, epgUrls: epgUrls);
  }

  @override
  Future<({EpgProgrammeDto? now, EpgProgrammeDto? next})> parseXmltvNowNext(
    String xml,
    String channelId,
    int nowKey,
  ) async => (now: null, next: null);

  @override
  Future<List<PluginRecordDto>> listPlugins({
    bool includePrivate = false,
    bool isTvMode = false,
  }) async => List.unmodifiable(_plugins.values);

  @override
  Future<List<PluginRecordDto>> loadPluginsFromStore({
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  }) async {
    final allow = (policy?.allowNsfw ?? false) && !isTvMode;
    return _plugins.values
        .where((p) => allow || p.contentRating != ContentRating.nsfw)
        .toList();
  }

  @override
  Future<PluginRecordDto> installPluginBundle(
    String manifestJson,
    Uint8List scriptBytes, {
    List<String> trustedPubkeysHex = const [],
    bool allowUnsignedLocalDev = false,
    String? sourceUrl,
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  }) async {
    final rec = PluginRecordDto(
      id: 'stub_plugin',
      name: 'Stub Plugin',
      version: '0.1.0',
      sha256Hex: '',
      enabled: true,
      sourceUrl: sourceUrl,
      manifestJson: manifestJson,
      scriptSource: utf8.decode(scriptBytes, allowMalformed: true),
      updatedAtMs: DateTime.now().millisecondsSinceEpoch,
    );
    _plugins[rec.id] = rec;
    return rec;
  }

  @override
  Future<MutationAckDto> upsertPlugin(
    PluginRecordDto plugin, {
    ContentRating contentRating = ContentRating.general,
  }) async {
    _plugins[plugin.id] = plugin;
    return MutationAckDto(
      id: plugin.id,
      ok: true,
      updatedAtMs: plugin.updatedAtMs,
    );
  }

  @override
  Future<MutationAckDto> setPluginEnabled(
    String id,
    bool enabled, {
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  }) async {
    final prev = _plugins[id];
    if (prev != null) {
      _plugins[id] = PluginRecordDto(
        id: prev.id,
        name: prev.name,
        version: prev.version,
        sha256Hex: prev.sha256Hex,
        enabled: enabled,
        sourceUrl: prev.sourceUrl,
        contentRating: prev.contentRating,
        manifestJson: prev.manifestJson,
        scriptSource: prev.scriptSource,
        authSpec: prev.authSpec,
        updatedAtMs: DateTime.now().millisecondsSinceEpoch,
      );
    }
    return MutationAckDto(
      id: id,
      ok: prev != null,
      updatedAtMs: DateTime.now().millisecondsSinceEpoch,
    );
  }

  @override
  Future<MutationAckDto> deletePlugin(String id) async => MutationAckDto(
    id: id,
    ok: _plugins.remove(id) != null,
    updatedAtMs: DateTime.now().millisecondsSinceEpoch,
  );

  @override
  Future<String> probePlugin(
    String manifestJson,
    Uint8List scriptBytes,
    String roomId, {
    List<String> trustedPubkeysHex = const [],
    bool allowUnsignedLocalDev = false,
    ContentFilterPolicy? policy,
    bool isTvMode = false,
    String? requestId,
  }) async => jsonEncode({'room_id': roomId, 'status': 'stub_ok'});

  @override
  Future<PlayResolutionDto> fetchPlayResolution(
    String platformId,
    String roomId, {
    String? qualityId,
    bool includePrivate = false,
    bool isTvMode = false,
    String? requestId,
  }) async => PlayResolutionDto(
    platformId: platformId,
    roomId: roomId,
    appliedQualityId: qualityId ?? 'default',
    qualities: const [],
    lines: const [],
  );

  @override
  Future<StreamSessionLeaseDto> openStreamSession(
    String platformId,
    String roomId, {
    String? qualityId,
    bool includePrivate = false,
    bool isTvMode = false,
  }) async {
    final id = _nextId++;
    _openLeases.add(id);
    return StreamSessionLeaseDto(
      handleId: id,
      keepaliveActive: true,
      resolution: PlayResolutionDto(
        platformId: platformId,
        roomId: roomId,
        appliedQualityId: qualityId ?? 'default',
        qualities: const [],
        lines: const [],
      ),
    );
  }

  @override
  Future<bool> isStreamSessionAlive(int handleId) async =>
      _openLeases.contains(handleId);

  @override
  Future<String?> streamSessionLastError(int handleId) async => null;

  @override
  Future<bool> closeStreamSession(int handleId) async =>
      _openLeases.remove(handleId);

  @override
  Future<int> connectDanmakuFromLease(
    int handleId, {
    int chatCap = 512,
    int priorityCap = 128,
    int dedupWindow = 256,
  }) async => _nextId++;

  @override
  Future<String> registerRelaySession({
    required String sessionId,
    required String upstreamUrl,
    required String site,
    required bool isFlv,
    String? authToken,
    Map<String, String> headers = const {},
  }) async {
    final suffix = (authToken != null && authToken.isNotEmpty)
        ? '?token=$authToken'
        : '';
    return 'http://127.0.0.1:0/stream/$sessionId$suffix';
  }

  @override
  Future<String> registerRelayForLease({
    required String sessionId,
    required int leaseHandleId,
    required String upstreamUrl,
    required String site,
    required bool isFlv,
    List<String> backupUrls = const [],
    Map<String, String> headers = const {},
    String? authToken,
    int? stallTimeoutMs,
  }) => registerRelaySession(
    sessionId: sessionId,
    upstreamUrl: upstreamUrl,
    site: site,
    isFlv: isFlv,
    authToken: authToken,
    headers: headers,
  );

  @override
  Future<String> registerRelayWithConfig(RelayRegisterRequestDto request) =>
      registerRelaySession(
        sessionId: request.sessionId,
        upstreamUrl: request.upstreamUrl,
        site: request.site,
        isFlv: request.isFlv,
        authToken: request.authToken,
        headers: request.headers,
      );

  @override
  Future<bool> switchRelayRoute({
    required String sessionId,
    required String upstreamUrl,
    List<String> backupUrls = const [],
    Map<String, String> headers = const {},
    int? expiresAtMs,
  }) async => upstreamUrl.trim().isNotEmpty;

  @override
  Future<bool> relayUnregisterSession(String sessionId) async => true;

  @override
  Future<List<String>> listActiveRecordings() async =>
      _recordingSessions.toList()..sort();

  @override
  Future<RelayStatsDto?> getRelayStats(String sessionId) async =>
      const RelayStatsDto(
        bytesTransferred: 0,
        activeLineId: 'primary',
        failoverCount: 0,
      );

  @override
  Future<bool> startZeroCopyRecord({
    required String sessionId,
    required String outputDir,
    required String filePrefix,
    int maxSliceDurationSecs = 0,
    int maxSliceBytes = 0,
  }) async {
    _recordingSessions.add(sessionId);
    return true;
  }

  @override
  Future<bool> stopZeroCopyRecord(String sessionId) async {
    return _recordingSessions.remove(sessionId);
  }

  @override
  Future<bool> isRelayRecording(String sessionId) async =>
      _recordingSessions.contains(sessionId);

  @override
  Future<int> connectLiveDanmaku(
    String platformId,
    String roomId, {
    int chatCap = 512,
    int priorityCap = 128,
    int dedupWindow = 256,
  }) async => _nextId++;

  @override
  Future<bool> closeDanmakuSession(int sessionId) async => true;

  @override
  Future<String?> getDanmakuLastError(int sessionId) async => null;

  @override
  List<DanmakuItem> drainDanmakuFrame(int sessionId, {int maxBatch = 6}) {
    return const <DanmakuItem>[];
  }

  @override
  Future<List<DanmakuItem>> decodeDanmakuPacket(
    String platformId,
    Uint8List packet,
  ) async => const [];

  @override
  Future<void> configureAuthVault(String dbPath, String masterKeyHex) async {}

  @override
  Future<AuthLoginSpecDto?> getAuthLoginSpec(String platformId) async => null;

  @override
  Future<void> setAuthCookie(
    String platformId,
    String rawCookie, {
    String? profileId,
  }) async {
    final norm = platformId.trim().toLowerCase();
    final prof = (profileId == null || profileId.trim().isEmpty)
        ? 'default'
        : profileId.trim();
    final key = '$norm::$prof';
    _sessions[key] = AccountSessionMetaDto(
      accountKey: key,
      platformId: norm,
      profileId: prof,
      status: AuthSessionStatus.valid,
      updatedAtMs: DateTime.now().millisecondsSinceEpoch,
    );
  }

  @override
  Future<int> importNetscapeCookies(
    String platformId,
    String cookiesTxt, {
    String? extraDomain,
    String? profileId,
  }) async {
    await setAuthCookie(platformId, 'imported', profileId: profileId);
    return cookiesTxt.isEmpty ? 0 : 1;
  }

  @override
  Future<List<AccountSessionMetaDto>> listAuthSessions() async =>
      List.unmodifiable(_sessions.values);

  @override
  Future<bool> deleteAuthSession(String platformId, {String? profileId}) async {
    final norm = platformId.trim().toLowerCase();
    final prof = (profileId == null || profileId.trim().isEmpty)
        ? 'default'
        : profileId.trim();
    return _sessions.remove('$norm::$prof') != null;
  }

  @override
  Future<AuthSessionStatus> getAuthStatus(
    String platformId, {
    String? profileId,
  }) async {
    final norm = platformId.trim().toLowerCase();
    final prof = (profileId == null || profileId.trim().isEmpty)
        ? 'default'
        : profileId.trim();
    return _sessions['$norm::$prof']?.status ?? AuthSessionStatus.missing;
  }

  @override
  Future<AuthChallengeDto> getAuthChallenge(
    String platformId,
    String reason,
  ) async {
    final norm = platformId.trim().toLowerCase();
    final meta = _sessions['$norm::default'];
    return AuthChallengeDto(
      platformId: norm,
      status: meta?.status ?? AuthSessionStatus.missing,
      reason: reason,
    );
  }

  @override
  Future<({String platformId, String roomId})?> resolveLiveInput(
    String raw,
  ) async {
    final trimmed = raw.trim();
    if (trimmed.isEmpty) return null;
    if (trimmed.contains(':') && !trimmed.contains('://')) {
      final parts = trimmed.split(':');
      if (parts.length == 2 && parts[0].isNotEmpty && parts[1].isNotEmpty) {
        return (
          platformId: parts[0].trim().toLowerCase(),
          roomId: parts[1].trim(),
        );
      }
    }
    final uri = Uri.tryParse(trimmed);
    if (uri != null && uri.host.isNotEmpty) {
      final host = uri.host.toLowerCase();
      final segs = uri.pathSegments.where((s) => s.isNotEmpty).toList();
      if (host.contains('live.bilibili.com') && segs.isNotEmpty) {
        return (platformId: 'bilibili', roomId: segs.first);
      }
      if (host.contains('douyu.com') && segs.isNotEmpty) {
        return (platformId: 'douyu', roomId: segs.last);
      }
      if (host.contains('huya.com') && segs.isNotEmpty) {
        return (platformId: 'huya', roomId: segs.last);
      }
      if (host.contains('live.douyin.com') && segs.isNotEmpty) {
        return (platformId: 'douyin', roomId: segs.first);
      }
      if (host.contains('twitch.tv') && segs.isNotEmpty) {
        return (platformId: 'twitch', roomId: segs.first);
      }
      if (host.contains('kick.com') && segs.isNotEmpty) {
        return (platformId: 'kick', roomId: segs.first);
      }
    }
    return null;
  }

  @override
  Future<Map<String, Object?>> resolveScenePreset(
    String category, {
    List<String> tags = const [],
    AspectProfile aspect = AspectProfile.auto,
  }) async => const {};

  @override
  Future<({int imported, int skipped})> importV5FollowsJson(
    String jsonPayload, {
    String? dbPath,
  }) async {
    try {
      final decoded = jsonDecode(jsonPayload);
      if (decoded is! List) {
        throw const AppErrorDto(
          code: 'validation',
          detail: 'expected JSON array',
        );
      }
      var imported = 0;
      var skipped = 0;
      final now = DateTime.now().millisecondsSinceEpoch;
      for (final raw in decoded) {
        if (raw is! Map) {
          skipped++;
          continue;
        }
        final pid =
            (raw['platform_id'] ?? raw['platform'] ?? raw['siteId'])
                ?.toString()
                .trim()
                .toLowerCase() ??
            '';
        final rid =
            (raw['room_id'] ?? raw['roomId'] ?? raw['id'])?.toString().trim() ??
            '';
        if (pid.isEmpty || rid.isEmpty) {
          skipped++;
          continue;
        }
        final name =
            (raw['creator_name'] ?? raw['name'] ?? raw['userName'])
                ?.toString()
                .trim() ??
            rid;
        final title =
            (raw['title'] ?? raw['roomName'])?.toString().trim() ?? name;
        _follows['$pid:$rid'] = FollowSummaryDto(
          platformId: pid,
          roomId: rid,
          creatorName: name.isEmpty ? rid : name,
          title: title.isEmpty ? name : title,
          coverUrl: raw['cover_url']?.toString() ?? raw['face']?.toString(),
          followedAtMs: now - imported,
        );
        imported++;
      }
      return (imported: imported, skipped: skipped);
    } on AppErrorDto {
      rethrow;
    } on Object catch (e) {
      throw AppErrorDto(code: 'validation', detail: '$e');
    }
  }

  @override
  Future<bool> verifyPluginBundle(
    String manifestJson,
    Uint8List scriptBytes, {
    List<String> trustedPubkeysHex = const [],
    bool allowUnsignedLocalDev = false,
    bool allowPrivate = false,
    bool isTvMode = false,
  }) async => allowUnsignedLocalDev && scriptBytes.isNotEmpty;
}
