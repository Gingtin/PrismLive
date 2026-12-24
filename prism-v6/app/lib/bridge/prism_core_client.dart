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
  final String? language;
  final List<String> tags;
  final Map<String, String> metadata;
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
  });

  final int bytesTransferred;
  final String activeLineId;
  final int failoverCount;
  final String? lastError;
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

/// Summary card DTO strictly excluding large metadata blobs.
class FollowSummaryDto {
  const FollowSummaryDto({
    required this.platformId,
    required this.roomId,
    required this.creatorName,
    required this.title,
    required this.followedAtMs,
    this.customSpaceId,
  });

  final String platformId;
  final String roomId;
  final String creatorName;
  final String title;
  final String? customSpaceId;
  final int followedAtMs;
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
  });

  final bool notModified;
  final String? etag;
  final List<IptvChannelDto> channels;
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

/// 1:1 Dart interface matching `crates/prism-ffi/src/lib.rs` and `src/rpc.rs`.
/// Implemented by [FfiPrismCoreClient] (dedicated background `dart:ffi` worker
/// isolate talking to `libprism_ffi.so` / `prism_ffi.dll`) and [StubPrismCoreClient]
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
  Future<MutationAckDto> setNetworkProxy(String? defaultProxy);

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
    ContentDomainKind domain = ContentDomainKind.custom,
    AspectProfile aspect = AspectProfile.auto,
    ContentRating contentRating = ContentRating.general,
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
  Future<List<IptvChannelDto>> parseM3uFiltered(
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
  Future<bool> relayUnregisterSession(String sessionId);
  Future<List<String>> listActiveRecordings();

  Future<RelayStatsDto?> getRelayStats(String sessionId);

  Future<bool> startZeroCopyRecord({
    required String sessionId,
    required String outputDir,
    required String filePrefix,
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
/// prior to linking the compiled `libprism_ffi` native binary.
class StubPrismCoreClient implements PrismCoreClient {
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
  Future<MutationAckDto> setNetworkProxy(String? defaultProxy) async =>
      MutationAckDto(
        id: 'network_proxy',
        ok: true,
        updatedAtMs: DateTime.now().millisecondsSinceEpoch,
      );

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
  Future<RoomSummary> fetchRoomDetail(
    String platformId,
    String roomId, {
    bool includePrivate = false,
    bool isTvMode = false,
    String? requestId,
  }) async => RoomSummary(
    platformId: platformId,
    roomId: roomId,
    title: '$platformId:$roomId',
    creatorName: roomId,
    isLive: false,
  );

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
    return targets
        .map(
          (t) => LiveStatusSnapshotDto(
            platformId: t.platformId,
            roomId: t.roomId,
            isLive: false,
            title: '${t.platformId}:${t.roomId}',
            creatorName: t.roomId,
            viewerCount: 0,
            checkedAtMs: now,
          ),
        )
        .toList();
  }

  @override
  Future<List<SpaceCollectionDto>> listSpaces({
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  }) async => List.unmodifiable(_spaces.values);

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
    final filtered =
        _follows.values
            .where(
              (f) => customSpaceId == null || f.customSpaceId == customSpaceId,
            )
            .toList()
          ..sort((a, b) => b.followedAtMs.compareTo(a.followedAtMs));
    final items = filtered.take(limit.clamp(1, 200)).toList();
    return CursorPageDto(items: items, hasMore: filtered.length > items.length);
  }

  @override
  Future<MutationAckDto> upsertFollow(
    FollowSummaryDto follow, {
    ContentDomainKind domain = ContentDomainKind.custom,
    AspectProfile aspect = AspectProfile.auto,
    ContentRating contentRating = ContentRating.general,
  }) async {
    final key = '${follow.platformId}:${follow.roomId}';
    _follows[key] = follow;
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
        _follows[key] = FollowSummaryDto(
          platformId: prev.platformId,
          roomId: prev.roomId,
          creatorName: prev.creatorName,
          title: prev.title,
          customSpaceId: customSpaceId,
          followedAtMs: prev.followedAtMs,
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
    _history.removeWhere((e) => e.id == entry.id);
    _history.insert(0, entry);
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
  }) async => CursorPageDto(
    items: _history.take(limit.clamp(1, 200)).toList(),
    hasMore: _history.length > limit,
  );

  @override
  Future<MutationAckDto> deleteHistory(String id) async {
    _history.removeWhere((e) => e.id == id);
    return MutationAckDto(
      id: id,
      ok: true,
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
  }) async => '[]';

  @override
  Future<({int imported, int skipped})> importV5FollowsChannel(
    String jsonPayload, {
    String taskId = 'import_v5',
    String? requestId,
  }) async {
    _eventController.add(
      AppEventDto(
        kind: 'task_progress',
        progress: ProgressEventDto(
          taskId: taskId,
          stage: 'completed',
          current: 0,
          total: 0,
          message: '预览模式跳过导入',
          done: true,
        ),
      ),
    );
    return (imported: 0, skipped: 0);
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
  Future<List<IptvChannelDto>> parseM3uFiltered(
    String content, {
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  }) async => const [];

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
  }) async => '{}';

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
    if (trimmed.contains(':') && !trimmed.contains('://')) {
      final parts = trimmed.split(':');
      if (parts.length == 2 && parts[0].isNotEmpty && parts[1].isNotEmpty) {
        return (platformId: parts[0].toLowerCase(), roomId: parts[1]);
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
    return (imported: 0, skipped: 0);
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
