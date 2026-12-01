// F.5a item 5: full backups carry the IPTV playlists and the multi-view's
// last arrangement besides the search words; 3.x's files leave them alone.
import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:live_core/live_core.dart';
import 'package:live_iptv/live_iptv.dart';
import 'package:live_store/live_store.dart';
import 'package:pure_live/app/iptv_library.dart';
import 'package:pure_live/app/services.dart';
import 'package:pure_live/features/multiview/logic/multiview_session.dart';
import 'package:pure_live/features/privacy/private_mode_manager.dart';
import 'package:pure_live/features/search/search_history.dart';
import 'package:pure_live/shared/backup/backup_data.dart';
import 'package:pure_live/shared/backup/backup_iptv.dart';

import '../support.dart';

final DateTime _at = DateTime(2026, 10, 1, 20);

IptvPlaylist _playlist(
  String id, {
  String name = '',
  String source = 'https://lists.example/tv.m3u',
  bool isPrivate = false,
}) => IptvPlaylist(
  id: id,
  name: name.isEmpty ? 'List $id' : name,
  format: IptvPlaylistFormat.m3u,
  source: source,
  lastRefresh: _at,
  createdAt: _at,
  isPrivate: isPrivate,
);

IptvChannel _channel(String id, String playlist, {bool favorite = false, bool isPrivate = false}) => IptvChannel(
  id: id,
  playlistId: playlist,
  entry: IptvEntry(
    name: 'Channel $id',
    streamUrl: 'https://streams.example/$id.m3u8',
    tvgId: 'tvg-$id',
    groupTitle: 'News',
    channelNumber: 7,
    catchupMode: 'append',
    catchupDays: 3,
    httpHeaders: const {'Referer': 'https://lists.example/'},
    isPrivate: isPrivate,
  ),
  favorite: favorite,
  sortOrder: 2,
);

const EpgSource _guide = EpgSource(id: 'g1', name: 'Guide', source: 'https://epg.example/t.xml.gz');

/// A file as it comes back from disk: through JSON text.
Map<String, Object?> _roundTrip(Map<String, Object?> json) => jsonDecode(jsonEncode(json)) as Map<String, Object?>;

void main() {
  setUpAll(loadStrings);

  late AppServices source;
  late AppServices target;
  setUp(() async {
    source = await testServices();
    target = await testServices();
  });
  tearDown(() async {
    await source.close();
    await target.close();
  });

  Future<IptvLibrary> fill(LiveStore store) async {
    final library = StoreIptvLibrary(store);
    await library.saveGuide(_guide, const [], const [], expected: null);
    await library.savePlaylist(_playlist(IptvPlaylist.hotId, name: 'hot'), [
      _channel('hot-1', IptvPlaylist.hotId),
    ], expected: null);
    await library.savePlaylist(
      _playlist('p1'),
      [_channel('c1', 'p1', favorite: true), _channel('c2', 'p1')],
      expected: null,
      mappings: (
        upserts: [
          EpgMapping(
            channelId: 'c1',
            playlistId: 'p1',
            epgChannelKey: epgChannelKey('g1', 'one'),
            epgSourceId: 'g1',
            origin: 'manual',
            locked: true,
          ),
        ],
        deletes: const [],
      ),
    );
    await writeMultiviewSession(store.meta, {
      'layout': 'quad',
      'smallCellsLowQuality': true,
      'danmaku': false,
      'rooms': [
        LiveRoom(platform: 'douyu', roomId: '1', nick: 'a').toJson(),
        null,
        LiveRoom(platform: 'bilibili', roomId: '2', nick: 'b').toJson(),
      ],
    });
    return library;
  }

  test('c1, c2: a full backup has the playlists (not the built-in one), the guides and the arrangement', () async {
    final store = source.store;
    await fill(store);
    final file = await exportBackup(BackupService(store), store, BackupScope.all);
    final iptv = file[iptvLibrarySection]! as Map<String, Object?>;
    final playlists = iptv['playlists']! as List<Object?>;
    expect(playlists, hasLength(1), reason: 'the hot playlist is built in');
    final playlist = playlists.single! as Map<String, Object?>;
    expect(playlist['id'], 'p1');
    expect([for (final channel in playlist['channels']! as List<Object?>) (channel! as Map)['id']], ['c1', 'c2']);
    expect((playlist['mappings']! as List<Object?>).single, containsPair('locked', true));
    expect((iptv['guides']! as List<Object?>).single, containsPair('source', 'https://epg.example/t.xml.gz'));
    expect((file[multiviewSection]! as Map)['session'], containsPair('layout', 'quad'));
    // 3.x's own IPTV section (the settings) is still there.
    expect(file['iptv'], isA<Map<String, Object?>>());
    // A follows-only file has neither.
    final follows = await exportBackup(BackupService(store), store, BackupScope.follows);
    expect(follows.keys, isNot(contains(iptvLibrarySection)));
    expect(follows.keys, isNot(contains(multiviewSection)));
  });

  test('private IPTV identities keep legacy follows, history and areas out of backups', () async {
    final store = source.store;
    final library = StoreIptvLibrary(store);
    await library.savePlaylist(_playlist('secret', isPrivate: true), [
      _channel('secret-channel', 'secret', isPrivate: true),
    ], expected: null);
    final room = LiveRoom(platform: 'iptv', roomId: 'secret-channel', nick: 'Legacy secret');
    const area = LiveArea(
      platform: 'iptv',
      areaType: 'secret',
      areaId: 'secret-channel',
      areaName: 'Legacy secret area',
    );
    await store.follows.add(room);
    await store.history.record(room);
    await store.followAreas.add(area);
    final tag = (await store.tags.add('legacy-secret-tag'))!;
    await store.tags.setTagsOf(room, [tag.id]);
    await store.localEvents.add(
      LocalEvent(
        at: _at,
        kind: LocalEventKind.chat,
        platform: 'iptv',
        roomId: 'secret-channel',
        text: 'legacy-secret-chat',
      ),
    );

    final identities = await privateIptvIdentities(library);
    expect(identities.roomKeys, contains(room.identityKey));
    expect(identities.areaKeys, contains(area.identityKey));
    final service = backupServiceFor(store);
    final all = jsonEncode(await exportBackup(service, store, BackupScope.all));
    final follows = jsonEncode(await exportBackup(service, store, BackupScope.follows));
    for (final encoded in [all, follows]) {
      expect(encoded, isNot(contains('secret-channel')));
      expect(encoded, isNot(contains('Legacy secret area')));
      expect(encoded, isNot(contains('legacy-secret-tag')));
      expect(encoded, isNot(contains('legacy-secret-chat')));
    }
  });

  test('c1, c2: restoring shows the change, replaces the playlists, adds the guide and the arrangement', () async {
    await fill(source.store);
    final file = _roundTrip(await exportBackup(BackupService(source.store), source.store, BackupScope.all));

    final store = target.store;
    final library = StoreIptvLibrary(store);
    await library.savePlaylist(_playlist(IptvPlaylist.hotId, name: 'hot'), [
      _channel('mine-hot', IptvPlaylist.hotId),
    ], expected: null);
    await library.savePlaylist(_playlist('old'), [_channel('o1', 'old')], expected: null);

    final preview = await previewRestore(store, file, BackupScope.all);
    final iptv = preview.parts.firstWhere((part) => part.kind == RestorePartKind.iptv);
    expect((iptv.current, iptv.incoming, iptv.added, iptv.removed), (1, 1, 1, 1));
    final multiview = preview.parts.firstWhere((part) => part.kind == RestorePartKind.multiview);
    expect((multiview.current, multiview.incoming, multiview.added), (0, 2, 2));

    await restoreBackup(BackupService(store), store, file, BackupScope.all);
    expect([
      for (final playlist in await library.playlists()) playlist.id,
    ], unorderedEquals([IptvPlaylist.hotId, 'p1']));
    expect((await library.playlist('p1'))!.lastRefresh, _at);
    final channels = await library.channels('p1');
    expect([for (final channel in channels) channel.id], ['c1', 'c2'], reason: 'ids kept: followed channels match');
    final first = channels.first;
    expect((first.favorite, first.sortOrder, first.entry.tvgId, first.entry.channelNumber), (true, 2, 'tvg-c1', 7));
    expect(first.entry.httpHeaders, isNotEmpty);
    expect(first.entry.catchupDays, 3);
    expect((await library.mappings('p1')).single.locked, isTrue);
    expect([for (final channel in await library.channels(IptvPlaylist.hotId)) channel.id], ['mine-hot']);
    expect((await library.guideSources()).single.source, _guide.source);
    final session = await readMultiviewSession(store.meta);
    expect(session!['layout'], 'quad');
    expect((session['rooms']! as List).whereType<Map<String, Object?>>(), hasLength(2));
  });

  test('a 3.x backup has neither: the playlists and the arrangement stay', () async {
    final store = target.store;
    final library = await fill(store);
    final legacy = {
      'backupVersion': 3,
      'favorite': {'favoriteRooms': <Object?>[], 'favoriteAreas': <Object?>[]},
      'iptv': {'isAutoSyncEnabled': true},
    };
    final preview = await previewRestore(store, legacy, BackupScope.all);
    expect(preview.kept, containsAll([RestorePartKind.iptv, RestorePartKind.multiview]));
    await restoreBackup(BackupService(store), store, legacy, BackupScope.all);
    expect([
      for (final playlist in await library.playlists()) playlist.id,
    ], unorderedEquals([IptvPlaylist.hotId, 'p1']));
    expect((await readMultiviewSession(store.meta))!['layout'], 'quad');
  });

  test('private IPTV and multiview entries never leave the device', () async {
    final store = source.store;
    final library = StoreIptvLibrary(store);
    await library.saveGuide(_guide, const [], const [], expected: null);
    await library.savePlaylist(
      _playlist('public'),
      [_channel('public-channel', 'public'), _channel('private-channel', 'public', isPrivate: true)],
      expected: null,
      mappings: (
        upserts: [
          EpgMapping(
            channelId: 'public-channel',
            playlistId: 'public',
            epgChannelKey: epgChannelKey('g1', 'public'),
            epgSourceId: 'g1',
          ),
          EpgMapping(
            channelId: 'private-channel',
            playlistId: 'public',
            epgChannelKey: epgChannelKey('g1', 'private'),
            epgSourceId: 'g1',
            origin: 'manual',
          ),
        ],
        deletes: const [],
      ),
    );
    await library.savePlaylist(_playlist('secret', isPrivate: true), [
      _channel('secret-channel', 'secret', isPrivate: true),
    ], expected: null);
    await writeMultiviewSession(store.meta, {
      'rooms': [
        LiveRoom(platform: 'bilibili', roomId: 'public').toJson(),
        LiveRoom(platform: 'huya', roomId: 'private', isPrivate: true).toJson(),
      ],
    });

    final file = await exportBackup(BackupService(store), store, BackupScope.all);
    final playlists = (file[iptvLibrarySection]! as Map)['playlists']! as List;
    expect(playlists, hasLength(1));
    final playlist = playlists.single! as Map;
    expect(playlist['id'], 'public');
    expect([for (final channel in playlist['channels']! as List) (channel! as Map)['id']], ['public-channel']);
    expect([for (final mapping in playlist['mappings']! as List) (mapping! as Map)['channelId']], ['public-channel']);
    final rooms = multiviewSessionIn(file)!['rooms']! as List;
    expect(rooms, hasLength(1));
    expect((rooms.single! as Map)['roomId'], 'public');
  });

  test('restore preview counts only public local entries while private mode is locked', () async {
    final publicRoom = LiveRoom(platform: 'bilibili', roomId: 'public', nick: 'Public');
    await source.store.follows.add(publicRoom);
    await source.store.history.record(publicRoom);
    final publicTag = (await source.store.tags.add('Public tag'))!;
    await source.store.tags.setTagsOf(publicRoom, [publicTag.id]);
    await source.store.localEvents.add(
      LocalEvent(
        at: _at,
        kind: LocalEventKind.chat,
        platform: publicRoom.platform,
        roomId: publicRoom.roomId,
        roomName: publicRoom.nick,
        text: 'public chat',
      ),
    );
    final file = _roundTrip(await exportBackup(BackupService(source.store), source.store, BackupScope.all));

    final privateRoom = LiveRoom(platform: 'huya', roomId: 'private', nick: 'Private', isPrivate: true);
    await target.store.follows.add(privateRoom);
    await target.store.history.record(privateRoom);
    final privateTag = (await target.store.tags.add('Private tag'))!;
    await target.store.tags.setTagsOf(privateRoom, [privateTag.id]);
    await target.store.localEvents.add(
      LocalEvent(
        at: _at.add(const Duration(hours: 1)),
        kind: LocalEventKind.chat,
        platform: privateRoom.platform,
        roomId: privateRoom.roomId,
        roomName: privateRoom.nick,
        text: 'private chat',
      ),
    );

    PrivateModeManager.instance.lock();
    addTearDown(PrivateModeManager.instance.lock);
    final preview = await previewRestore(target.store, file, BackupScope.all);
    for (final kind in [
      RestorePartKind.follows,
      RestorePartKind.history,
      RestorePartKind.tags,
      RestorePartKind.localEvents,
    ]) {
      final part = preview.parts.singleWhere((part) => part.kind == kind);
      expect((part.current, part.incoming, part.added), (0, 1, 1), reason: '$kind must count only public backup data');
    }
  });

  test('restore keeps local private IPTV channels, mappings and multiview cells', () async {
    final sourceStore = source.store;
    final sourceLibrary = StoreIptvLibrary(sourceStore);
    await sourceLibrary.saveGuide(_guide, const [], const [], expected: null);
    await sourceLibrary.savePlaylist(_playlist('public'), [_channel('incoming', 'public')], expected: null);
    await writeMultiviewSession(sourceStore.meta, {
      'rooms': [LiveRoom(platform: 'bilibili', roomId: 'incoming').toJson()],
    });
    final file = _roundTrip(await exportBackup(BackupService(sourceStore), sourceStore, BackupScope.all));

    final store = target.store;
    final library = StoreIptvLibrary(store);
    await library.saveGuide(_guide, const [], const [], expected: null);
    await library.savePlaylist(
      _playlist('secret', isPrivate: true),
      [_channel('secret-channel', 'secret', isPrivate: true)],
      expected: null,
      mappings: (
        upserts: [
          EpgMapping(
            channelId: 'secret-channel',
            playlistId: 'secret',
            epgChannelKey: epgChannelKey('g1', 'secret'),
            epgSourceId: 'g1',
            origin: 'manual',
            locked: true,
          ),
        ],
        deletes: const [],
      ),
    );
    await writeMultiviewSession(store.meta, {
      'rooms': [LiveRoom(platform: 'huya', roomId: 'private', isPrivate: true).toJson(), null],
    });
    final secretRoom = LiveRoom(platform: 'iptv', roomId: 'secret-channel', nick: 'Local secret');
    const secretArea = LiveArea(
      platform: 'iptv',
      areaType: 'secret',
      areaId: 'secret-channel',
      areaName: 'Local secret area',
    );
    await store.follows.add(secretRoom);
    await store.history.record(secretRoom);
    await store.followAreas.add(secretArea);

    await restoreBackup(backupServiceFor(store), store, file, BackupScope.all);
    expect([for (final playlist in await library.playlists()) playlist.id], unorderedEquals(['public', 'secret']));
    final secret = await library.channels('secret');
    expect(secret.single.id, 'secret-channel');
    expect(secret.single.isPrivate, isTrue);
    expect((await library.mappings('secret')).single.locked, isTrue);
    expect((await store.follows.all()).single.roomId, 'secret-channel');
    expect((await store.history.all()).single.roomId, 'secret-channel');
    expect((await store.followAreas.all()).single.identityKey, secretArea.identityKey);
    final rooms = (await readMultiviewSession(store.meta))!['rooms']! as List;
    expect(rooms, hasLength(2));
    expect((rooms.first! as Map)['roomId'], 'private');
    expect((rooms.last! as Map)['roomId'], 'incoming');
  });

  test('search restore ignores private and legacy words and keeps local private history', () async {
    PrivateModeManager.instance.lock();
    addTearDown(PrivateModeManager.instance.lock);
    final store = target.store;
    await store.meta.set(
      SearchHistory.key,
      jsonEncode([
        {'word': 'local-public', 'isPrivate': false},
        {'word': 'local-private', 'isPrivate': true},
      ]),
    );
    final file = _roundTrip(await exportBackup(BackupService(source.store), source.store, BackupScope.all));
    file[searchSection] = {
      'history': [
        {'word': 'incoming-public', 'isPrivate': false},
        {'word': 'incoming-private', 'isPrivate': true},
        'legacy-private',
      ],
    };

    final preview = await previewRestore(store, file, BackupScope.all);
    final search = preview.parts.firstWhere((part) => part.kind == RestorePartKind.search);
    expect((search.current, search.incoming, search.added, search.removed), (1, 1, 1, 1));
    await restoreBackup(BackupService(store), store, file, BackupScope.all);

    final history = SearchHistory(store.meta);
    await history.load();
    addTearDown(history.dispose);
    expect(history.words, ['incoming-public']);
    expect([for (final entry in await SearchHistory.publicEntries(store.meta)) entry.word], ['incoming-public']);
    final stored = jsonDecode((await store.meta.get(SearchHistory.key))!) as List;
    expect(stored, contains(equals({'word': 'local-private', 'isPrivate': true})));
    expect(jsonEncode(stored), isNot(contains('incoming-private')));
    expect(jsonEncode(stored), isNot(contains('legacy-private')));

    PrivateModeManager.instance.unlockForTesting();
    expect(history.words, ['local-private', 'incoming-public']);
  });

  test('a legacy-only search section is ignored instead of clearing local history', () async {
    final store = target.store;
    final original = jsonEncode([
      {'word': 'local-public', 'isPrivate': false},
      {'word': 'local-private', 'isPrivate': true},
    ]);
    await store.meta.set(SearchHistory.key, original);
    final file = _roundTrip(await exportBackup(BackupService(source.store), source.store, BackupScope.all));
    file[searchSection] = {
      'history': [
        'legacy-private',
        {'word': 'unmarked-private'},
        {'word': 'marked-private', 'isPrivate': true},
      ],
    };

    final preview = await previewRestore(store, file, BackupScope.all);
    expect(preview.kept, contains(RestorePartKind.search));
    await restoreBackup(BackupService(store), store, file, BackupScope.all);
    expect(await store.meta.get(SearchHistory.key), original);
  });

  test('search preview does not reveal local private matches', () async {
    final store = target.store;
    await store.meta.set(
      SearchHistory.key,
      jsonEncode([
        {'word': 'shared-term', 'isPrivate': true},
      ]),
    );
    final file = _roundTrip(await exportBackup(BackupService(source.store), source.store, BackupScope.all));
    file[searchSection] = {
      'history': [
        {'word': 'shared-term', 'isPrivate': false},
      ],
    };

    final preview = await previewRestore(store, file, BackupScope.all);
    final search = preview.parts.firstWhere((part) => part.kind == RestorePartKind.search);
    expect((search.current, search.incoming), (0, 1), reason: 'the preview only counts public backup data');
    await restoreBackup(BackupService(store), store, file, BackupScope.all);
    expect(await SearchHistory.publicEntries(store.meta), isEmpty);
    expect(jsonDecode((await store.meta.get(SearchHistory.key))!), [
      {'word': 'shared-term', 'isPrivate': true},
    ]);
  });

  test('search restore keeps local private entries ahead of the history limit', () async {
    final store = target.store;
    await store.meta.set(
      SearchHistory.key,
      jsonEncode([
        {'word': 'local-private', 'isPrivate': true},
      ]),
    );
    final file = _roundTrip(await exportBackup(BackupService(source.store), source.store, BackupScope.all));
    file[searchSection] = {
      'history': [
        for (var i = 0; i < SearchHistory.limit; i++) {'word': 'public-$i', 'isPrivate': false},
      ],
    };

    final preview = await previewRestore(store, file, BackupScope.all);
    final search = preview.parts.firstWhere((part) => part.kind == RestorePartKind.search);
    // The preview is public-only: it must not reveal that a private entry
    // reserves one of the limited slots during the actual restore.
    expect((search.current, search.incoming), (0, SearchHistory.limit));

    await restoreBackup(BackupService(store), store, file, BackupScope.all);
    final stored = jsonDecode((await store.meta.get(SearchHistory.key))!) as List;
    expect(stored, hasLength(SearchHistory.limit));
    expect(stored.first, {'word': 'local-private', 'isPrivate': true});
    expect(await SearchHistory.publicEntries(store.meta), hasLength(SearchHistory.limit - 1));
  });

  test('unreadable entries and repeated ids are left out; an arrangement that is not one is ignored', () {
    final backup = iptvBackupIn({
      iptvLibrarySection: {
        'playlists': [
          {'id': '', 'name': 'x', 'format': 'm3u'},
          {'id': 'p', 'name': 'P', 'format': 'zip'},
          {
            'id': 'q',
            'name': 'Q',
            'format': 'txt',
            'channels': [
              {'id': 'c', 'url': ''},
              {'id': 'd', 'url': 'https://x.example/d'},
              'nonsense',
            ],
          },
          // The same id again: the first one counts.
          {'id': 'q', 'name': 'Q2', 'format': 'm3u'},
        ],
        'guides': [
          {'id': 'g', 'name': 'G', 'source': ''},
        ],
      },
    })!;
    expect([for (final entry in backup.playlists) entry.playlist.id], ['q']);
    expect([for (final channel in backup.playlists.single.channels) channel.id], ['d']);
    expect(backup.guides, isEmpty);
    expect(iptvBackupIn({'iptv': <String, Object?>{}}), isNull);
    expect(
      multiviewSessionIn({
        multiviewSection: {
          'session': {'rooms': 'x'},
        },
      }),
      isNull,
    );
    expect(multiviewSessionOf({'layout': 'single', 'extra': 1}), {
      'layout': 'single',
      'smallCellsLowQuality': false,
      'danmaku': false,
      'rooms': <Object?>[],
    });
  });
}
