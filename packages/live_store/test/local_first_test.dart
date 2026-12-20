import 'dart:convert';

import 'package:live_core/live_core.dart';
import 'package:live_store/live_store.dart';
import 'package:test/test.dart';

import 'support.dart';

void main() {
  group('Local-First primitives', () {
    test('generateUuidV7 generates valid RFC 9562 UUIDv7', () {
      final id1 = generateUuidV7();
      final id2 = generateUuidV7();

      expect(id1, isNot(id2));
      // Format: 8-4-4-4-12 hex characters
      expect(
        RegExp(r'^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$').hasMatch(id1),
        isTrue,
        reason: 'UUIDv7 must match RFC 9562 format with version 7 and variant 1',
      );
      expect(RegExp(r'^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$').hasMatch(id2), isTrue);
    });

    test('hybridLogicalClock produces monotonic timestamps', () {
      final t1 = hybridLogicalClock();
      final t2 = hybridLogicalClock(t1);
      final t3 = hybridLogicalClock(t2);

      expect(t2, greaterThan(t1));
      expect(t3, greaterThan(t2));
    });
  });

  group('Local-First database contracts', () {
    test('follows store populates sync_id, updated_at, and is_deleted', () async {
      final store = await memoryStore();
      final room = LiveRoom(platform: 'huya', roomId: '10188', nick: 'DANK1NG');

      await store.follows.add(room);

      final rows = await store.database.rows('SELECT sync_id, updated_at, is_deleted FROM follows WHERE identity = ?', [
        room.identityKey,
      ]);
      expect(rows, hasLength(1));
      final syncId = rows.single.read<String>('sync_id');
      final updatedAt = rows.single.read<int>('updated_at');
      final isDeleted = rows.single.read<int>('is_deleted');

      expect(syncId, isNotEmpty);
      expect(RegExp('^[0-9a-f]{8}-[0-9a-f]{4}-7').hasMatch(syncId), isTrue);
      expect(updatedAt, greaterThan(0));
      expect(isDeleted, equals(0));
    });

    test('history store populates sync_id, updated_at, and is_deleted', () async {
      final store = await memoryStore();
      final room = LiveRoom(platform: 'douyu', roomId: '6657', nick: 'Machine');

      await store.history.record(room);

      final rows = await store.database.rows('SELECT sync_id, updated_at, is_deleted FROM history WHERE identity = ?', [
        room.identityKey,
      ]);
      expect(rows, hasLength(1));
      final syncId = rows.single.read<String>('sync_id');
      final updatedAt = rows.single.read<int>('updated_at');
      final isDeleted = rows.single.read<int>('is_deleted');

      expect(syncId, isNotEmpty);
      expect(RegExp('^[0-9a-f]{8}-[0-9a-f]{4}-7').hasMatch(syncId), isTrue);
      expect(updatedAt, greaterThan(0));
      expect(isDeleted, equals(0));
    });

    test('follow areas store populates sync_id, updated_at, and is_deleted', () async {
      final store = await memoryStore();
      const area = LiveArea(platform: 'huya', areaId: '1', areaName: '网游');

      await store.followAreas.add(area);

      final rows = await store.database.rows(
        'SELECT sync_id, updated_at, is_deleted FROM follow_areas WHERE identity = ?',
        [area.identityKey],
      );
      expect(rows, hasLength(1));
      final syncId = rows.single.read<String>('sync_id');
      final updatedAt = rows.single.read<int>('updated_at');
      final isDeleted = rows.single.read<int>('is_deleted');

      expect(syncId, isNotEmpty);
      expect(RegExp('^[0-9a-f]{8}-[0-9a-f]{4}-7').hasMatch(syncId), isTrue);
      expect(updatedAt, greaterThan(0));
      expect(isDeleted, equals(0));
    });
  });

  group('LocalFirstSyncManager & Private Content Isolation Gate', () {
    test('exportDelta strictly excludes private rooms and areas (100% physical filter)', () async {
      final store = await memoryStore();

      // Add normal rooms
      final normalRoom = LiveRoom(platform: 'bilibili', roomId: '12345', nick: 'Normal Streamer');
      await store.follows.add(normalRoom);

      // Add a user-marked private room
      final privateRoom = LiveRoom(platform: 'huya', roomId: '99999', nick: 'Private Streamer', isPrivate: true);
      await store.follows.add(privateRoom);

      // Add normal history and private history
      await store.history.record(normalRoom);
      await store.history.record(privateRoom);

      // Add normal area
      const normalArea = LiveArea(platform: 'huya', areaId: '10', areaName: '网游');
      await store.followAreas.add(normalArea);

      // Verify that database indeed contains both records internally
      expect(await store.follows.all(), hasLength(2));
      expect(await store.history.all(), hasLength(2));
      expect(await store.followAreas.all(), hasLength(1));

      // Now run exportDelta
      final delta = await store.syncManager.exportDelta();

      final follows = (delta['follows']! as List).cast<Map<String, Object?>>();
      final history = (delta['history']! as List).cast<Map<String, Object?>>();
      final areas = (delta['followAreas']! as List).cast<Map<String, Object?>>();

      // Private records MUST be completely absent from delta
      expect(follows, hasLength(1));
      expect((follows.first['room']! as Map)['platform'], 'bilibili');
      expect(follows.any((f) => (f['room']! as Map)['isPrivate'] == true), isFalse);

      expect(history, hasLength(1));
      expect((history.first['room']! as Map)['platform'], 'bilibili');
      expect(history.any((h) => (h['room']! as Map)['isPrivate'] == true), isFalse);

      expect(areas, hasLength(1));
      expect((areas.first['area']! as Map)['platform'], 'huya');
    });

    test('exportDelta uses global private identities for tags and room_tags', () async {
      final store = await memoryStore();
      final publicRoom = LiveRoom(platform: 'bilibili', roomId: 'public-room');
      final privateRoom = LiveRoom(platform: 'huya', roomId: 'private-room-secret', isPrivate: true);
      final adultRoom = LiveRoom(platform: 'douyu', roomId: 'adult-room-secret', restriction: LiveRestriction.adult);
      await store.follows.add(publicRoom);
      await store.follows.add(privateRoom);
      await store.history.record(adultRoom);
      final publicTag = (await store.tags.add('Public tag'))!;
      final privateTag = (await store.tags.add('private-tag-secret'))!;
      final mixedTag = (await store.tags.add('mixed-tag-secret'))!;
      await store.tags.setTagsOf(publicRoom, [publicTag.id, mixedTag.id]);
      await store.tags.setTagsOf(privateRoom, [privateTag.id, mixedTag.id]);
      await store.database.run('UPDATE follows SET updated_at = CASE WHEN identity = ? THEN 1 ELSE 2 END', [
        privateRoom.identityKey,
      ]);
      await store.database.run('UPDATE history SET updated_at = 1');
      await store.database.run('UPDATE tags SET updated_at = 2');
      await store.database.run('UPDATE room_tags SET updated_at = 2');

      final delta = await store.syncManager.exportDelta(sinceHlc: 1);
      final encoded = jsonEncode(delta);
      final tags = (delta['tags']! as List).cast<Map<String, Object?>>();
      final roomTags = (delta['roomTags']! as List).cast<Map<String, Object?>>();

      expect(delta['follows'], hasLength(1));
      expect(delta['history'], isEmpty);
      expect(tags.map((tag) => tag['name']), ['Public tag']);
      expect(roomTags, hasLength(1));
      expect(roomTags.single['room'], publicRoom.identityKey);
      expect(roomTags.single['tagId'], publicTag.id);
      expect(encoded, isNot(contains('private-room-secret')));
      expect(encoded, isNot(contains('adult-room-secret')));
      expect(encoded, isNot(contains('private-tag-secret')));
      expect(encoded, isNot(contains('mixed-tag-secret')));
      await store.close();
    });

    test('legacy isNsfw room JSON stays private on export', () async {
      final store = await memoryStore();
      final room = LiveRoom(platform: 'huya', roomId: 'legacy-private').toJson()..['isNsfw'] = true;
      await store.database.run(
        'INSERT INTO follows (identity, position, room, sync_id, updated_at, is_deleted) VALUES (?, 0, ?, ?, ?, 0)',
        [
          LiveRoom.identityKeyFor(platform: 'huya', roomId: 'legacy-private'),
          jsonEncode(room),
          generateUuidV7(),
          hybridLogicalClock(),
        ],
      );

      final delta = await store.syncManager.exportDelta();
      final backup = await BackupService(store).exportAll();
      expect(delta['follows'], isEmpty);
      expect((backup['favorite']! as Map)['favoriteRooms']! as List, isEmpty);
      expect(jsonEncode(backup), isNot(contains('legacy-private')));
      await store.close();
    });

    test('extra private IPTV identities filter legacy rooms and areas in both directions', () async {
      final store = await memoryStore();
      final privateRoom = LiveRoom(platform: 'iptv', roomId: 'secret-channel', nick: 'Local secret');
      final publicRoom = LiveRoom(platform: 'iptv', roomId: 'public-channel', nick: 'Public');
      const privateArea = LiveArea(
        platform: 'iptv',
        areaType: 'secret-list',
        areaId: 'secret-channel',
        areaName: 'Local secret area',
      );
      const publicArea = LiveArea(platform: 'iptv', areaType: 'public-list', areaId: 'public-channel');
      await store.follows.add(privateRoom);
      await store.follows.add(publicRoom);
      await store.history.record(privateRoom);
      await store.followAreas.add(privateArea);
      await store.followAreas.add(publicArea);
      final manager = LocalFirstSyncManager(
        store,
        extraPrivateIdentities: () async => (roomKeys: {privateRoom.identityKey}, areaKeys: {privateArea.identityKey!}),
      );

      final delta = await manager.exportDelta();
      final follows = (delta['follows']! as List).cast<Map<String, Object?>>();
      final areas = (delta['followAreas']! as List).cast<Map<String, Object?>>();
      expect(follows.single['identity'], publicRoom.identityKey);
      expect(delta['history'], isEmpty);
      expect(areas.single['identity'], publicArea.identityKey);
      expect(jsonEncode(delta), isNot(contains('secret-channel')));
      expect(jsonEncode(delta), isNot(contains('secret-list')));

      final updatedAt = hybridLogicalClock() + 1000000;
      final incoming = <String, Object?>{
        'follows': [
          {
            'identity': privateRoom.identityKey,
            'room': LiveRoom(platform: 'iptv', roomId: 'secret-channel', nick: 'Injected').toJson(),
            'updatedAt': updatedAt,
            'isDeleted': true,
          },
        ],
        'history': [
          {
            'identity': privateRoom.identityKey,
            'room': LiveRoom(platform: 'iptv', roomId: 'secret-channel', nick: 'Injected').toJson(),
            'updatedAt': updatedAt,
          },
        ],
        'followAreas': [
          {
            'identity': privateArea.identityKey,
            'area': const LiveArea(
              platform: 'iptv',
              areaType: 'secret-list',
              areaId: 'secret-channel',
              areaName: 'Injected',
            ).toJson(),
            'updatedAt': updatedAt,
            'isDeleted': true,
          },
        ],
      };
      expect(await manager.applyDelta(incoming), 0);
      expect((await store.follows.all()).singleWhere((room) => room.roomId == 'secret-channel').nick, 'Local secret');
      expect((await store.history.all()).single.nick, 'Local secret');
      expect(
        (await store.followAreas.all()).singleWhere((area) => area.areaId == 'secret-channel').areaName,
        'Local secret area',
      );
      await store.close();
    });

    test('applyDelta applies remote changes and enforces LWW', () async {
      final storeA = await memoryStore();
      final storeB = await memoryStore();

      final room1 = LiveRoom(platform: 'douyu', roomId: '11111', nick: 'Douyu Streamer');
      await storeA.follows.add(room1);

      final deltaA = await storeA.syncManager.exportDelta();
      final applied = await storeB.syncManager.applyDelta(deltaA);
      expect(applied, 1);

      final followsB = await storeB.follows.all();
      expect(followsB, hasLength(1));
      expect(followsB.first.roomId, '11111');

      // Applying older or same delta to storeA should not overwrite (LWW)
      final reapplied = await storeA.syncManager.applyDelta(deltaA);
      expect(reapplied, 0);
    });

    test('applyDelta cannot overwrite local private rooms with public changes', () async {
      final store = await memoryStore();
      final privateFollow = LiveRoom(platform: 'huya', roomId: '900', nick: 'Local Follow', isPrivate: true);
      final privateHistory = LiveRoom(
        platform: 'douyu',
        roomId: '901',
        nick: 'Local History',
        restriction: LiveRestriction.adult,
      );
      await store.follows.add(privateFollow);
      await store.history.record(privateHistory);
      final updatedAt = hybridLogicalClock() + 1000000;
      final incomingPrivate = LiveRoom(platform: 'huya', roomId: '902', isPrivate: true);
      final delta = <String, Object?>{
        'follows': [
          {
            'identity': privateFollow.identityKey,
            'room': LiveRoom(platform: 'huya', roomId: '900', nick: 'Injected Follow').toJson(),
            'updatedAt': updatedAt,
            'isDeleted': true,
          },
          {
            'identity': incomingPrivate.identityKey,
            'room': incomingPrivate.toJson(),
            'updatedAt': updatedAt,
            'isDeleted': false,
          },
          {
            'identity': incomingPrivate.identityKey,
            'room': LiveRoom(platform: 'huya', roomId: '902', nick: 'Injected Public Duplicate').toJson(),
            'updatedAt': updatedAt,
            'isDeleted': false,
          },
        ],
        'history': [
          {
            'identity': privateHistory.identityKey,
            'room': LiveRoom(platform: 'douyu', roomId: '901', nick: 'Injected History').toJson(),
            'updatedAt': updatedAt,
            'isDeleted': false,
          },
        ],
      };

      expect(await store.syncManager.applyDelta(delta), 0);
      final follows = await store.follows.all();
      final history = await store.history.all();
      expect(follows, hasLength(1));
      expect(follows.single.isPrivate, isTrue);
      expect(follows.single.nick, 'Local Follow');
      expect(history, hasLength(1));
      expect(history.single.effectiveRestriction, LiveRestriction.adult);
      expect(history.single.nick, 'Local History');
      await store.close();
    });

    test('exportEncryptedDelta and applyEncryptedDelta roundtrip', () async {
      final storeSender = await memoryStore();
      final storeReceiver = await memoryStore();

      await storeSender.follows.add(LiveRoom(platform: 'huya', roomId: '520', nick: 'Huya Star'));

      const syncPassphrase = 'SyncPassword!999';
      final encryptedBytes = await storeSender.syncManager.exportEncryptedDelta(syncPassphrase);

      expect(encryptedBytes, isNotEmpty);

      // Decrypt and apply on receiver
      final modifiedCount = await storeReceiver.syncManager.applyEncryptedDelta(encryptedBytes, syncPassphrase);

      expect(modifiedCount, 1);
      final receivedFollows = await storeReceiver.follows.all();
      expect(receivedFollows, hasLength(1));
      expect(receivedFollows.first.roomId, '520');
    });

    test('BackupService exportAll and exportFollows 100% exclude private content', () async {
      final store = await memoryStore();
      final backup = BackupService(store);

      await store.follows.add(LiveRoom(platform: 'bilibili', roomId: '1', nick: 'Bili'));
      await store.follows.add(LiveRoom(platform: 'huya', roomId: '2', nick: 'Private', isPrivate: true));

      await store.history.record(LiveRoom(platform: 'douyu', roomId: '3', nick: 'Douyu'));
      await store.history.record(LiveRoom(platform: 'huya', roomId: '4', nick: 'Private', isPrivate: true));

      final allBackup = await backup.exportAll();
      final favSection = allBackup['favorite']! as Map<String, Object?>;
      final histSection = allBackup['history']! as Map<String, Object?>;

      final favRooms = favSection['favoriteRooms']! as List;
      final histRooms = histSection['historyRooms']! as List;

      expect(favRooms, hasLength(1));
      expect((favRooms.first as Map)['platform'], 'bilibili');

      expect(histRooms, hasLength(1));
      expect((histRooms.first as Map)['platform'], 'douyu');

      final favBackup = await backup.exportFollows();
      final favOnlyRooms = (favBackup['favorite']! as Map)['favoriteRooms']! as List;
      expect(favOnlyRooms, hasLength(1));
      expect((favOnlyRooms.first as Map)['platform'], 'bilibili');
    });

    test('exportDelta skips corrupted JSON rows and garbageCollectTombstones prunes old soft-deletes', () async {
      final store = await memoryStore();
      await store.follows.add(LiveRoom(platform: 'bilibili', roomId: 'good-1'));
      await store.database.run(
        'INSERT INTO follows (identity, position, room, sync_id, updated_at, is_deleted) VALUES (?, 1, ?, ?, ?, 0)',
        ['corrupt:1', '{not valid json', generateUuidV7(), 500],
      );
      await store.database.run(
        'INSERT INTO follow_areas (identity, position, area, sync_id, updated_at, is_deleted) VALUES (?, 0, ?, ?, ?, 0)',
        ['corrupt:area', '{bad', generateUuidV7(), 500],
      );
      await store.database.run(
        'INSERT INTO follows (identity, position, room, sync_id, updated_at, is_deleted) VALUES (?, 2, ?, ?, ?, 1)',
        ['old:del', jsonEncode(LiveRoom(platform: 'huya', roomId: 'old').toJson()), generateUuidV7(), 100],
      );
      await store.database.run(
        'INSERT INTO follows (identity, position, room, sync_id, updated_at, is_deleted) VALUES (?, 3, ?, ?, ?, 1)',
        ['new:del', jsonEncode(LiveRoom(platform: 'huya', roomId: 'new').toJson()), generateUuidV7(), 900],
      );

      final delta = await store.syncManager.exportDelta();
      final follows = (delta['follows']! as List).cast<Map<String, Object?>>();
      expect(follows.any((r) => r['identity'] == 'corrupt:1'), isFalse);
      expect(delta['followAreas'], isEmpty);

      final removed = await store.syncManager.garbageCollectTombstones(beforeHlc: 500);
      expect(removed, 1);
      final remaining = await store.database.rows('SELECT identity FROM follows ORDER BY identity');
      final ids = remaining.map((r) => r.read<String>('identity')).toList();
      expect(ids, isNot(contains('old:del')));
      expect(ids, contains('new:del'));

      expect(receiveHybridLogicalClock(4000000000000000, 100), greaterThan(4000000000000000));
      await store.close();
    });
  });
}
