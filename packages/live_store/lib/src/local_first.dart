import 'dart:convert';
import 'dart:math' as math;
import 'dart:typed_data';

import 'package:live_core/live_core.dart';
import 'package:live_store/src/crypto/sync_cipher.dart';
import 'package:live_store/src/database.dart';
import 'package:live_store/src/live_store.dart';
import 'package:live_store/src/local_events.dart';

/// RFC 9562 UUIDv7 generator for Local-First entity identities.
///
/// Uses 48-bit UNIX epoch timestamp in milliseconds for time-based ordering,
/// followed by 74 bits of cryptographically secure random entropy.
String generateUuidV7() {
  final random = math.Random.secure();
  final nowMs = DateTime.now().toUtc().millisecondsSinceEpoch;
  final timeHigh = (nowMs >> 16) & 0xFFFFFFFF;
  final timeLow = nowMs & 0xFFFF;
  final verRandom = 0x7000 | random.nextInt(0x1000);
  final varRandom = 0x8000 | random.nextInt(0x4000);
  final rand1 = random.nextInt(0x10000);
  final rand2 = random.nextInt(0x10000);
  final rand3 = random.nextInt(0x10000);

  String hex(int val, int width) => val.toRadixString(16).padLeft(width, '0');

  return '${hex(timeHigh, 8)}-${hex(timeLow, 4)}-${hex(verRandom, 4)}-${hex(varRandom, 4)}-${hex(rand1, 4)}${hex(rand2, 4)}${hex(rand3, 4)}';
}

/// Room and followed-area identities that must stay on this device.
typedef PrivateContentIdentities = ({Set<String> roomKeys, Set<String> areaKeys});

/// Reads private identities stored outside the local-first tables.
typedef PrivateContentIdentitiesLookup = Future<PrivateContentIdentities> Function();

/// Whether [room] is private content that must stay on this device.
bool isPrivateLiveRoom(LiveRoom room) =>
    room.isPrivate ||
    SiteIds.descriptorOf(room.platform).isPrivate ||
    room.effectiveRestriction == LiveRestriction.adult;

/// Whether [identity] names a room in [privateRoomKeys].
bool isPrivateRoomIdentity(String identity, Set<String> privateRoomKeys) {
  final colon = identity.indexOf(':');
  if (colon <= 0) return privateRoomKeys.contains(identity);
  final normalized = LiveRoom.identityKeyFor(
    platform: identity.substring(0, colon),
    roomId: identity.substring(colon + 1),
  );
  return privateRoomKeys.contains(normalized);
}

/// Private room identities from every local table that can name a room.
///
/// This deliberately ignores sync watermarks: a tag or event changed after
/// a private follow/history row still belongs to that private room.
Future<Set<String>> privateRoomKeysInStore(LiveStore store) async =>
    (await privateContentIdentitiesInStore(store)).roomKeys;

/// Private room and followed-area identities from local-first tables and an
/// optional store outside them, such as the app's IPTV library.
Future<PrivateContentIdentities> privateContentIdentitiesInStore(
  LiveStore store, {
  PrivateContentIdentitiesLookup? extra,
}) async {
  final keys = <String>{};
  for (final table in const [StoreTables.follows, StoreTables.history]) {
    for (final row in await store.database.rows('SELECT identity, room FROM $table')) {
      final identity = row.read<String>('identity');
      try {
        final room = LiveRoom.fromJson((jsonDecode(row.read<String>('room')) as Map).cast<String, Object?>());
        if (isPrivateLiveRoom(room)) keys.add(room.identityKey);
      } on Object {
        // Fail closed for corrupted rows whose identity belongs to a private platform.
        final colon = identity.indexOf(':');
        if (colon > 0 && SiteIds.descriptorOf(identity.substring(0, colon)).isPrivate) {
          keys.add(identity);
        }
      }
    }
  }
  for (final row in await store.database.rows(
    "SELECT DISTINCT platform, room_id FROM local_events WHERE platform != '' AND room_id != ''",
  )) {
    final platform = row.read<String>('platform');
    if (SiteIds.descriptorOf(platform).isPrivate) {
      keys.add(LiveRoom.identityKeyFor(platform: platform, roomId: row.read<String>('room_id')));
    }
  }
  for (final row in await store.database.rows('SELECT DISTINCT room FROM room_tags')) {
    final identity = row.read<String>('room');
    final colon = identity.indexOf(':');
    if (colon > 0 && SiteIds.descriptorOf(identity.substring(0, colon)).isPrivate) {
      keys.add(LiveRoom.identityKeyFor(platform: identity.substring(0, colon), roomId: identity.substring(colon + 1)));
    }
  }
  final areaKeys = <String>{};
  for (final row in await store.database.rows('SELECT identity, area FROM follow_areas')) {
    final identity = row.read<String>('identity');
    try {
      final area = LiveArea.fromJson((jsonDecode(row.read<String>('area')) as Map).cast<String, Object?>());
      final key = area.identityKey;
      if (SiteIds.descriptorOf(area.platform).isPrivate && key != null) areaKeys.add(key);
    } on Object {
      final colon = identity.indexOf(':');
      if (colon > 0 && SiteIds.descriptorOf(identity.substring(0, colon)).isPrivate) {
        areaKeys.add(identity);
      }
    }
  }
  final outside = await extra?.call();
  return (roomKeys: {...keys, ...?outside?.roomKeys}, areaKeys: {...areaKeys, ...?outside?.areaKeys});
}

/// Whether [event] contains a private room identity or private platform.
bool isPrivateLocalEvent(LocalEvent event, Set<String> privateRoomKeys) {
  final platform = event.platform.trim();
  if (platform.isNotEmpty && SiteIds.descriptorOf(platform).isPrivate) return true;
  if (platform.isEmpty || event.roomId.trim().isEmpty) return false;
  return isPrivateRoomIdentity(LiveRoom.identityKeyFor(platform: platform, roomId: event.roomId), privateRoomKeys);
}

bool _isPrivateRoomJson(Map<String, Object?> room) => isPrivateLiveRoom(LiveRoom.fromJson(room));

Set<String> _privateRoomKeysInDelta(Map<String, Object?> delta) {
  final keys = <String>{};
  for (final section in ['follows', 'history']) {
    if (delta[section] case final List<dynamic> items) {
      for (final item in items.whereType<Map<String, Object?>>()) {
        if (item['room'] case final Map<String, Object?> room when _isPrivateRoomJson(room)) {
          keys.add(LiveRoom.fromJson(room).identityKey);
        }
      }
    }
  }
  if (delta['roomTags'] case final List<dynamic> items) {
    for (final item in items.whereType<Map<String, Object?>>()) {
      final identity = item['room'];
      if (identity is! String) continue;
      final colon = identity.indexOf(':');
      if (colon > 0 && SiteIds.descriptorOf(identity.substring(0, colon)).isPrivate) {
        keys.add(
          LiveRoom.identityKeyFor(platform: identity.substring(0, colon), roomId: identity.substring(colon + 1)),
        );
      }
    }
  }
  return keys;
}

Set<String> _privateAreaKeysInDelta(Map<String, Object?> delta) {
  final keys = <String>{};
  if (delta['followAreas'] case final List<dynamic> items) {
    for (final item in items.whereType<Map<String, Object?>>()) {
      if (item['area'] case final Map<String, Object?> area) {
        final parsed = LiveArea.fromJson(area);
        final key = parsed.identityKey;
        if (SiteIds.descriptorOf(parsed.platform).isPrivate && key != null) keys.add(key);
      }
    }
  }
  return keys;
}

/// Generates a monotonically non-decreasing timestamp in UTC.
int hybridLogicalClock([int lastHlc = 0]) {
  final nowUs = DateTime.now().toUtc().microsecondsSinceEpoch;
  return nowUs > lastHlc ? nowUs : lastHlc + 1;
}

/// Advances the local Hybrid Logical Clock past a received [remoteHlc]
/// so clock skew between devices cannot drop incoming updates.
int receiveHybridLogicalClock(int remoteHlc, [int localHlc = 0]) {
  final nowUs = DateTime.now().toUtc().microsecondsSinceEpoch;
  final high = math.max(nowUs, math.max(remoteHlc, localHlc));
  return high > math.max(remoteHlc, localHlc) ? high : high + 1;
}

/// Local-First incremental change-log synchronization manager for PureLive 4.x.
///
/// Implements:
/// - Delta export/import based on Hybrid Logical Clock watermarks (`updated_at > sinceHlc`).
/// - Last-Write-Wins (LWW) conflict resolution for concurrent edits across devices.
/// - Soft-deletes propagation via `is_deleted` column.
/// - Hard Invariant: private content is physically excluded from export and import.
/// - End-to-end AES-256-GCM encryption with PBKDF2 key derivation.
final class LocalFirstSyncManager {
  /// Creates the manager for [_store].
  const new(this._store, {this.extraPrivateIdentities});

  final LiveStore _store;

  /// Private identities held outside the local-first tables, such as IPTV.
  final PrivateContentIdentitiesLookup? extraPrivateIdentities;

  StoreDatabase get _db => _store.database;

  Future<PrivateContentIdentities> _privateIdentities() =>
      privateContentIdentitiesInStore(_store, extra: extraPrivateIdentities);

  /// Exports incremental delta changes created or updated after [sinceHlc].
  ///
  /// Strictly filters out private rooms and areas, including private IPTV rooms.
  Future<Map<String, Object?>> exportDelta({int sinceHlc = 0, String? deviceId}) async {
    final privateIdentities = await _privateIdentities();
    final privateRoomKeys = privateIdentities.roomKeys;
    final privateAreaKeys = privateIdentities.areaKeys;
    final followRows = await _db.rows(
      'SELECT identity, position, room, sync_id, updated_at, is_deleted FROM follows WHERE updated_at > ?',
      [sinceHlc],
    );
    final follows = <Map<String, Object?>>[];
    for (final row in followRows) {
      final roomJsonStr = row.read<String>('room');
      final Map<String, Object?> roomMap;
      try {
        roomMap = jsonDecode(roomJsonStr) as Map<String, Object?>;
      } on Object {
        continue;
      }
      final room = LiveRoom.fromJson(roomMap);
      final identity = row.read<String>('identity');
      if (isPrivateLiveRoom(room) ||
          isPrivateRoomIdentity(identity, privateRoomKeys) ||
          isPrivateRoomIdentity(room.identityKey, privateRoomKeys)) {
        continue;
      }

      follows.add({
        'identity': identity,
        'position': row.read<int>('position'),
        'room': roomMap,
        'syncId': row.read<String>('sync_id'),
        'updatedAt': row.read<int>('updated_at'),
        'isDeleted': row.read<int>('is_deleted') == 1,
      });
    }

    final historyRows = await _db.rows(
      'SELECT identity, seq, room, sync_id, updated_at, is_deleted FROM history WHERE updated_at > ?',
      [sinceHlc],
    );
    final history = <Map<String, Object?>>[];
    for (final row in historyRows) {
      final roomJsonStr = row.read<String>('room');
      final Map<String, Object?> roomMap;
      try {
        roomMap = jsonDecode(roomJsonStr) as Map<String, Object?>;
      } on Object {
        continue;
      }
      final room = LiveRoom.fromJson(roomMap);
      final identity = row.read<String>('identity');
      if (isPrivateLiveRoom(room) ||
          isPrivateRoomIdentity(identity, privateRoomKeys) ||
          isPrivateRoomIdentity(room.identityKey, privateRoomKeys)) {
        continue;
      }

      history.add({
        'identity': identity,
        'seq': row.read<int>('seq'),
        'room': roomMap,
        'syncId': row.read<String>('sync_id'),
        'updatedAt': row.read<int>('updated_at'),
        'isDeleted': row.read<int>('is_deleted') == 1,
      });
    }

    final areaRows = await _db.rows(
      'SELECT identity, position, area, sync_id, updated_at, is_deleted FROM follow_areas WHERE updated_at > ?',
      [sinceHlc],
    );
    final followAreas = <Map<String, Object?>>[];
    for (final row in areaRows) {
      final areaJsonStr = row.read<String>('area');
      final Map<String, Object?> areaMap;
      try {
        areaMap = jsonDecode(areaJsonStr) as Map<String, Object?>;
      } on Object {
        continue;
      }
      final area = LiveArea.fromJson(areaMap);
      final platform = area.platform.trim().toLowerCase();
      if (SiteIds.descriptorOf(platform).isPrivate || privateAreaKeys.contains(area.identityKey)) continue;

      followAreas.add({
        'identity': row.read<String>('identity'),
        'position': row.read<int>('position'),
        'area': areaMap,
        'syncId': row.read<String>('sync_id'),
        'updatedAt': row.read<int>('updated_at'),
        'isDeleted': row.read<int>('is_deleted') == 1,
      });
    }

    final allRoomTagRows = await _db.rows('SELECT room, tag_id FROM room_tags');
    final privateTagIds = {
      for (final row in allRoomTagRows)
        if (isPrivateRoomIdentity(row.read<String>('room'), privateRoomKeys)) row.read<String>('tag_id'),
    };
    final tagRows = await _db.rows(
      'SELECT id, position, name, description, updated_at, is_deleted FROM tags WHERE updated_at > ?',
      [sinceHlc],
    );
    final tags = [
      for (final row in tagRows)
        if (!privateTagIds.contains(row.read<String>('id')))
          {
            'id': row.read<String>('id'),
            'position': row.read<int>('position'),
            'name': row.read<String>('name'),
            'description': row.read<String>('description'),
            'updatedAt': row.read<int>('updated_at'),
            'isDeleted': row.read<int>('is_deleted') == 1,
          },
    ];

    final roomTagRows = await _db.rows(
      'SELECT room, tag_id, position, updated_at, is_deleted FROM room_tags WHERE updated_at > ?',
      [sinceHlc],
    );
    final roomTags = <Map<String, Object?>>[];
    for (final row in roomTagRows) {
      final room = row.read<String>('room');
      final tagId = row.read<String>('tag_id');
      if (isPrivateRoomIdentity(room, privateRoomKeys) || privateTagIds.contains(tagId)) continue;
      roomTags.add({
        'room': room,
        'tagId': tagId,
        'position': row.read<int>('position'),
        'updatedAt': row.read<int>('updated_at'),
        'isDeleted': row.read<int>('is_deleted') == 1,
      });
    }

    final blockRuleRows = await _db.rows(
      'SELECT kind, folded, value, position, updated_at, is_deleted FROM block_rules WHERE updated_at > ?',
      [sinceHlc],
    );
    final blockRules = [
      for (final row in blockRuleRows)
        {
          'kind': row.read<String>('kind'),
          'folded': row.read<String>('folded'),
          'value': row.read<String>('value'),
          'position': row.read<int>('position'),
          'updatedAt': row.read<int>('updated_at'),
          'isDeleted': row.read<int>('is_deleted') == 1,
        },
    ];

    return {
      'syncVersion': 4,
      'deviceId': deviceId ?? '',
      'sinceHlc': sinceHlc,
      'watermarkHlc': hybridLogicalClock(),
      'follows': follows,
      'history': history,
      'followAreas': followAreas,
      'tags': tags,
      'roomTags': roomTags,
      'blockRules': blockRules,
    };
  }

  /// Applies incoming [delta] changes with Last-Write-Wins (LWW) conflict resolution.
  ///
  /// Returns the number of applied record modifications.
  Future<int> applyDelta(Map<String, Object?> delta) async {
    var modified = 0;
    final affectedTables = <String>{};
    final localPrivateIdentities = await _privateIdentities();
    final privateRoomKeys = {...localPrivateIdentities.roomKeys, ..._privateRoomKeysInDelta(delta)};
    final privateAreaKeys = {...localPrivateIdentities.areaKeys, ..._privateAreaKeysInDelta(delta)};

    if (delta['follows'] case final List<dynamic> items) {
      for (final item in items.whereType<Map<String, Object?>>()) {
        final identity = item['identity'] as String?;
        final roomMap = item['room'] as Map<String, Object?>?;
        final updatedAt = item['updatedAt'] as int? ?? 0;
        final isDeleted = item['isDeleted'] == true ? 1 : 0;
        final position = item['position'] as int? ?? 0;
        final syncId = (item['syncId'] as String?)?.isNotEmpty == true ? item['syncId']! as String : generateUuidV7();

        if (identity == null || roomMap == null) continue;
        final room = LiveRoom.fromJson(roomMap);
        if (isPrivateLiveRoom(room) ||
            isPrivateRoomIdentity(identity, privateRoomKeys) ||
            isPrivateRoomIdentity(room.identityKey, privateRoomKeys)) {
          continue;
        }

        final existing = await _db.rows('SELECT updated_at FROM follows WHERE identity = ?', [identity]);
        if (existing.isNotEmpty && existing.single.read<int>('updated_at') >= updatedAt) {
          continue; // Local record is newer or same
        }

        await _db.run(
          'INSERT OR REPLACE INTO follows (identity, position, room, sync_id, updated_at, is_deleted) VALUES (?, ?, ?, ?, ?, ?)',
          [identity, position, jsonEncode(roomMap), syncId, updatedAt, isDeleted],
        );
        modified++;
        affectedTables.add(StoreTables.follows);
      }
    }

    if (delta['history'] case final List<dynamic> items) {
      for (final item in items.whereType<Map<String, Object?>>()) {
        final identity = item['identity'] as String?;
        final roomMap = item['room'] as Map<String, Object?>?;
        final updatedAt = item['updatedAt'] as int? ?? 0;
        final isDeleted = item['isDeleted'] == true ? 1 : 0;
        final seq = item['seq'] as int? ?? 0;
        final syncId = (item['syncId'] as String?)?.isNotEmpty == true ? item['syncId']! as String : generateUuidV7();

        if (identity == null || roomMap == null) continue;
        final room = LiveRoom.fromJson(roomMap);
        if (isPrivateLiveRoom(room) ||
            isPrivateRoomIdentity(identity, privateRoomKeys) ||
            isPrivateRoomIdentity(room.identityKey, privateRoomKeys)) {
          continue;
        }

        final existing = await _db.rows('SELECT updated_at FROM history WHERE identity = ?', [identity]);
        if (existing.isNotEmpty && existing.single.read<int>('updated_at') >= updatedAt) {
          continue;
        }

        await _db.run(
          'INSERT OR REPLACE INTO history (identity, seq, room, sync_id, updated_at, is_deleted) VALUES (?, ?, ?, ?, ?, ?)',
          [identity, seq, jsonEncode(roomMap), syncId, updatedAt, isDeleted],
        );
        modified++;
        affectedTables.add(StoreTables.history);
      }
    }

    if (delta['followAreas'] case final List<dynamic> items) {
      for (final item in items.whereType<Map<String, Object?>>()) {
        final identity = item['identity'] as String?;
        final areaMap = item['area'] as Map<String, Object?>?;
        final updatedAt = item['updatedAt'] as int? ?? 0;
        final isDeleted = item['isDeleted'] == true ? 1 : 0;
        final position = item['position'] as int? ?? 0;
        final syncId = (item['syncId'] as String?)?.isNotEmpty == true ? item['syncId']! as String : generateUuidV7();

        if (identity == null || areaMap == null) continue;
        final area = LiveArea.fromJson(areaMap);
        final areaKey = area.identityKey;
        if (SiteIds.descriptorOf(area.platform).isPrivate ||
            privateAreaKeys.contains(identity) ||
            (areaKey != null && privateAreaKeys.contains(areaKey))) {
          continue;
        }

        final existing = await _db.rows('SELECT updated_at FROM follow_areas WHERE identity = ?', [identity]);
        if (existing.isNotEmpty && existing.single.read<int>('updated_at') >= updatedAt) {
          continue;
        }

        await _db.run(
          'INSERT OR REPLACE INTO follow_areas (identity, position, area, sync_id, updated_at, is_deleted) VALUES (?, ?, ?, ?, ?, ?)',
          [identity, position, jsonEncode(areaMap), syncId, updatedAt, isDeleted],
        );
        modified++;
        affectedTables.add(StoreTables.followAreas);
      }
    }

    if (affectedTables.isNotEmpty) {
      await _db.notifyAllTables();
    }

    return modified;
  }

  /// Permanently purges soft-deleted tombstones (`is_deleted = 1`) older than
  /// [olderThan] (or [beforeHlc] microseconds when supplied for testing).
  ///
  /// Returns the number of deleted rows across local-first sync tables.
  Future<int> garbageCollectTombstones({Duration olderThan = const Duration(days: 30), int? beforeHlc}) async {
    final cutoff = beforeHlc ?? DateTime.now().toUtc().subtract(olderThan).microsecondsSinceEpoch;
    var removed = 0;
    const tables = [
      StoreTables.follows,
      StoreTables.history,
      StoreTables.followAreas,
      StoreTables.tags,
      StoreTables.roomTags,
      StoreTables.blockRules,
    ];
    for (final table in tables) {
      final countRows = await _db.rows(
        'SELECT COUNT(*) AS cnt FROM $table WHERE is_deleted = 1 AND updated_at > 0 AND updated_at < ?',
        [cutoff],
      );
      final count = countRows.isEmpty ? 0 : countRows.single.read<int>('cnt');
      if (count > 0) {
        await _db.run('DELETE FROM $table WHERE is_deleted = 1 AND updated_at > 0 AND updated_at < ?', [cutoff]);
        removed += count;
      }
    }
    if (removed > 0) {
      await _db.notifyAllTables();
    }
    return removed;
  }

  /// Exports and encrypts delta changes using [passphrase] with AES-256-GCM.
  Future<Uint8List> exportEncryptedDelta(String passphrase, {int sinceHlc = 0, String? deviceId}) async {
    final delta = await exportDelta(sinceHlc: sinceHlc, deviceId: deviceId);
    return SyncCipher.packEncryptedPayload(delta, passphrase);
  }

  /// Decrypts and applies delta changes from [packetBytes] using [passphrase].
  Future<int> applyEncryptedDelta(List<int> packetBytes, String passphrase) async {
    final delta = SyncCipher.unpackEncryptedPayload(packetBytes, passphrase);
    return await applyDelta(delta);
  }
}
