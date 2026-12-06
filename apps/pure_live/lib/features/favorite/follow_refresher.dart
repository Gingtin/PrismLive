import 'dart:async';
import 'dart:collection';
import 'dart:developer';
import 'dart:math' show Random;

import 'package:live_core/live_core.dart';

/// What one refresh pass found: the rooms to write back (fresh details, and
/// the stored room marked pending where the request failed) and how many
/// requests failed.
final class FollowRefreshResult {
  /// Creates the result.
  const new({required this.rooms, required this.failed});

  /// Rooms for `FollowStore.update`, which merges each into the stored one
  /// (`LiveRoom.mergeFrom`: an empty or placeholder name, title or cover
  /// keeps the stored value).
  final List<LiveRoom> rooms;

  /// Requests that failed or timed out.
  final int failed;
}

/// Refreshes followed rooms (3.x `FavoriteController._refreshRoomDetails`):
/// bounded batches where supported, at most `concurrency` workers, one adapter per
/// platform, a time limit per request, and a pause of [cooldown] for a room
/// whose last request failed unless the caller bypasses it.
///
/// A failed request keeps the stored room with its state pending
/// (`LiveRoom.pendingAfterError`; 3.x reset it to offline-looking
/// `status: false`). Rooms of retired platforms, and of platforms without
/// an adapter in this build (I03.2 c6), are not requested and stay as
/// stored.
final class FollowRefresher {
  /// Creates the refresher over [sites].
  new({
    required this.sites,
    this.timeout = const Duration(seconds: 10),
    this.cooldown = const Duration(minutes: 5),
    this.maxPerPlatformConcurrency,
    this.platformJitter = Duration.zero,
    DateTime Function()? now,
    Random? random,
  }) : _now = now ?? DateTime.now,
       _random = random ?? Random();

  /// The platforms.
  final SiteRegistry sites;

  /// The limit of one request (3.x `_roomRefreshTimeout`).
  final Duration timeout;

  /// How long a failed room is skipped by passes that honour it (3.x
  /// `_refreshFailureRetryAfter`).
  final Duration cooldown;

  /// Optional per-platform active request cap (e.g. 3 on Android to avoid risk control).
  final int? maxPerPlatformConcurrency;

  /// Base spacing (plus random jitter) between request starts on the same platform.
  final Duration platformJitter;

  final DateTime Function() _now;
  final Random _random;
  final Map<String, DateTime> _failedAt = {};
  final Map<String, Future<void>> _platformPacing = {};
  final Map<String, _PlatformGate> _platformGates = {};
  final Set<({Timer timer, Completer<void> done})> _pendingDelays = {};

  /// Cancels any active pacing delay timers (e.g. when disposing controllers).
  void cancelPendingDelays() {
    if (_pendingDelays.isEmpty) return;
    final entries = List.of(_pendingDelays);
    _pendingDelays.clear();
    for (final entry in entries) {
      entry.timer.cancel();
      if (!entry.done.isCompleted) entry.done.complete();
    }
  }

  /// Refreshes [rooms]; [onProgress] is called after each request with the
  /// number done and the total, [cancelled] is checked before each request.
  Future<FollowRefreshResult> refresh(
    List<LiveRoom> rooms, {
    required int concurrency,
    bool bypassCooldown = false,
    void Function(int done, int total)? onProgress,
    bool Function()? cancelled,
  }) async {
    final now = _now();
    final rawQueue = [
      for (final room in rooms)
        if (!SiteIds.isRetired(room.platform) &&
            sites.maybeOf(room.platform) != null &&
            (bypassCooldown || !(now.difference(_failedAt[room.identityKey] ?? DateTime(0)) < cooldown)))
          room,
    ];
    final queue = (maxPerPlatformConcurrency != null || platformJitter > Duration.zero)
        ? _interleaveByPlatform(rawQueue)
        : rawQueue;
    final batches = <List<LiveRoom>>[];
    final groups = <String, List<LiveRoom>>{};
    for (final room in queue) {
      if (sites.maybeOf(room.platform) is! LiveSiteFollowBatchRefresher) continue;
      final group = groups.putIfAbsent(room.platform, () => [])..add(room);
      if (group.length == 20) {
        batches.add(group);
        groups.remove(room.platform);
      }
    }
    batches.addAll(groups.values.where((group) => group.length > 1));
    final parallel = concurrency.clamp(1, 20);
    final confirmed = <String, LiveRoom>{};
    var nextBatch = 0;
    Future<void> batchWorker() async {
      while (nextBatch < batches.length && !(cancelled?.call() ?? false)) {
        final group = batches[nextBatch++];
        final site = sites.maybeOf(group.first.platform);
        if (site is! LiveSiteFollowBatchRefresher) continue;
        try {
          confirmed.addAll(await (site! as LiveSiteFollowBatchRefresher).refreshFollowBatch(group).timeout(timeout));
        } on Object {
          // The normal worker pool retries unconfirmed rooms individually.
        }
      }
    }

    await Future.wait([for (var i = 0; i < parallel; i++) batchWorker()]);
    final results = <LiveRoom>[];
    var failed = 0;
    var done = 0;
    var next = 0;
    Future<void> worker() async {
      while (next < queue.length) {
        if (cancelled?.call() ?? false) return;
        final room = queue[next++];
        final answer = confirmed[room.identityKey];
        final matches = answer != null && answer.hasSameIdentity(room);
        if (matches) _failedAt.remove(room.identityKey);
        final fresh = matches ? answer.withAudienceFallbackFrom(room) : await _load(room, cancelled: cancelled);
        if (cancelled?.call() ?? false) return;
        if (fresh == null) {
          failed++;
          results.add(room.pendingAfterError());
        } else {
          results.add(fresh);
        }
        onProgress?.call(++done, queue.length);
      }
    }

    await Future.wait([for (var i = 0; i < parallel; i++) worker()]);
    return FollowRefreshResult(rooms: results, failed: failed);
  }

  Future<LiveRoom?> _load(LiveRoom room, {bool Function()? cancelled}) async {
    final site = sites.maybeOf(room.platform);
    if (site == null) return null;
    final perPlatformCap = maxPerPlatformConcurrency?.clamp(1, 20);
    if (perPlatformCap != null) {
      await _acquirePlatformSlot(room.platform, perPlatformCap);
    }
    try {
      if (cancelled?.call() ?? false) return null;
      if (platformJitter > Duration.zero) {
        await _pacePlatformStart(room.platform, cancelled: cancelled);
        if (cancelled?.call() ?? false) return null;
      }
      return await _loadDetail(site, room);
    } finally {
      if (perPlatformCap != null) {
        _releasePlatformSlot(room.platform);
      }
    }
  }

  Future<void> _acquirePlatformSlot(String platform, int limit) async {
    final gate = _platformGates.putIfAbsent(platform, _PlatformGate.new);
    if (gate.active < limit) {
      gate.active++;
      return;
    }
    final waiter = Completer<void>();
    gate.waiters.addLast(waiter);
    await waiter.future;
  }

  void _releasePlatformSlot(String platform) {
    final gate = _platformGates[platform];
    if (gate == null) return;
    while (gate.waiters.isNotEmpty) {
      final next = gate.waiters.removeFirst();
      if (!next.isCompleted) {
        next.complete();
        return;
      }
    }
    if (gate.active > 0) gate.active--;
  }

  Future<void> _pacePlatformStart(String platform, {bool Function()? cancelled}) async {
    if (cancelled?.call() ?? false) return;
    final previous = _platformPacing[platform];
    final turn = Completer<void>();
    _platformPacing[platform] = turn.future;
    try {
      if (previous != null) {
        await previous;
        if (cancelled?.call() ?? false) return;
        final baseMs = platformJitter.inMilliseconds;
        final jitterMs = baseMs > 0 ? _random.nextInt(baseMs + 1) : 0;
        await _waitDelay(Duration(milliseconds: baseMs + jitterMs), cancelled: cancelled);
      }
    } finally {
      turn.complete();
    }
  }

  Future<void> _waitDelay(Duration duration, {bool Function()? cancelled}) {
    if (duration <= Duration.zero || (cancelled?.call() ?? false)) return Future.value();
    final done = Completer<void>();
    late final ({Timer timer, Completer<void> done}) entry;
    final timer = Timer(duration, () {
      _pendingDelays.remove(entry);
      if (!done.isCompleted) done.complete();
    });
    entry = (timer: timer, done: done);
    _pendingDelays.add(entry);
    return done.future;
  }

  static List<LiveRoom> _interleaveByPlatform(List<LiveRoom> rooms) {
    final buckets = <String, List<LiveRoom>>{};
    for (final room in rooms) {
      buckets.putIfAbsent(room.platform, () => []).add(room);
    }
    if (buckets.length <= 1) return rooms;
    final lists = buckets.values.toList(growable: false);
    final interleaved = <LiveRoom>[];
    for (var i = 0; interleaved.length < rooms.length; i++) {
      for (final list in lists) {
        if (i < list.length) interleaved.add(list[i]);
      }
    }
    return interleaved;
  }

  Future<LiveRoom?> _loadDetail(LiveSite site, LiveRoom room) async {
    try {
      final operation = site is LiveSiteRoomRefresher
          ? (site as LiveSiteRoomRefresher).getRoomDetailForRefresh(roomId: room.roomId)
          : site.getRoomDetail(roomId: room.roomId);
      final detail = await operation.timeout(timeout);
      _failedAt.remove(room.identityKey);
      return bindToFollow(room, detail).withAudienceFallbackFrom(room);
    } on Object catch (error) {
      _failedAt[room.identityKey] = _now();
      log('Follow refresh failed: ${room.identityKey}', name: 'FavoritePage', error: error);
      return null;
    }
  }
}

final class _PlatformGate {
  int active = 0;
  final Queue<Completer<void>> waiters = Queue<Completer<void>>();
}

/// [detail] under [follow]'s identity: a platform may answer with another
/// id for the same room (3.x `bindFavoriteRefreshResultToRequest`), which
/// the merge into the stored follow and its tags would otherwise ignore.
LiveRoom bindToFollow(LiveRoom follow, LiveRoom detail) => detail.hasSameIdentity(follow)
    ? detail
    : LiveRoom.fromJson({...detail.toJson(), 'platform': follow.platform, 'roomId': follow.roomId});
