import 'dart:convert';
import 'dart:io';

import 'package:live_core/live_core.dart';
import 'package:live_store/src/block_lists.dart';
import 'package:live_store/src/legacy/legacy_snapshot.dart';
import 'package:live_store/src/live_store.dart';
import 'package:live_store/src/local_events.dart';
import 'package:live_store/src/local_first.dart';
import 'package:live_store/src/secrets.dart';
import 'package:live_store/src/settings/setting.dart';
import 'package:live_store/src/settings/settings.dart';
import 'package:live_store/src/webdav.dart';

/// Backups in 3.x's file layout (backup_controller.dart at v3.2.11), so
/// files move both ways between 3.x and v4.
///
/// - Written with `backupVersion: 4` and 3.x's sections; 3.x reads any
///   version above 3 as "latest compatible" and ignores the keys it does
///   not know (v4's new settings, `startedAt`, the local interaction's
///   history in `localEvents`, D08.1).
/// - Read: the flat format without a version, versions 2..4, and the
///   follows-only file (`backupScope: favorites`).
/// - Accounts (`cookie`, `webdav` with passwords) only when asked, as in
///   3.x; the remembered sign-ins (V01.2) travel in `cookie` as
///   `<site>Accounts`.
final class BackupService {
  /// Creates the service for `store`.
  new(this._store, {this.extraPrivateIdentities});

  final LiveStore _store;

  /// Private identities held outside the local-first tables, such as IPTV.
  final PrivateContentIdentitiesLookup? extraPrivateIdentities;
  bool _restoring = false;

  Future<PrivateContentIdentities> _privateIdentities() =>
      privateContentIdentitiesInStore(_store, extra: extraPrivateIdentities);

  /// The version written.
  static const int version = 4;

  /// Everything as 3.x's full backup; [includeSensitiveData] adds cookies
  /// and WebDAV passwords (3.x `exportAllSettings`).
  Future<Map<String, Object?>> exportAll({bool includeSensitiveData = false}) async {
    final sections = <String, Map<String, Object?>>{};
    for (final setting in Settings.all) {
      if (setting.scope == SettingScope.internal) continue;
      final value = _store.settings.get(setting);
      sections.putIfAbsent(setting.section, () => {})[setting.backupKey] = setting == Settings.pageSizeOptions
          ? [for (final part in (value as String).split(',')) ?int.tryParse(part.trim())]
          : setting.encode(value);
    }
    final follows = await _store.follows.all();
    final history = await _store.history.all();
    final privateIdentities = await _privateIdentities();
    final privateRoomKeys = privateIdentities.roomKeys;
    final privateAreaKeys = privateIdentities.areaKeys;
    sections.putIfAbsent('favorite', () => {}).addAll({
      'shieldList': await _store.blockLists.list(BlockKind.keyword),
      'blockedDanmakuUsers': await _store.blockLists.list(BlockKind.user),
      'favoriteRooms': [
        for (final room in follows)
          if (!isPrivateLiveRoom(room) && !isPrivateRoomIdentity(room.identityKey, privateRoomKeys)) room.toJson(),
      ],
      'favoriteAreas': [
        for (final area in await _store.followAreas.all())
          if (!SiteIds.descriptorOf(area.platform).isPrivate && !privateAreaKeys.contains(area.identityKey))
            area.toJson(),
      ],
    });
    sections.putIfAbsent('history', () => {})['historyRooms'] = [
      for (final room in history)
        if (!isPrivateLiveRoom(room) && !isPrivateRoomIdentity(room.identityKey, privateRoomKeys)) room.toJson(),
    ];
    final tags = await _store.tags.all();
    final assignments = await _store.tags.assignments();
    final privateTagIds = _privateTagIds(assignments, privateRoomKeys);
    final exportedTags = [
      for (final tag in tags)
        if (!privateTagIds.contains(tag.id)) tag,
    ];
    final roomTags = <String, List<String>>{};
    for (final entry in assignments.entries) {
      if (isPrivateRoomIdentity(entry.key, privateRoomKeys)) continue;
      final ids = [
        for (final id in entry.value)
          if (!privateTagIds.contains(id)) id,
      ];
      if (ids.isNotEmpty) roomTags[entry.key] = ids;
    }
    sections['tags'] = {
      'tags': [for (var i = 0; i < exportedTags.length; i++) exportedTags[i].toJson(i)],
      'roomTagsMap': roomTags,
    };
    // D08.1: the local interaction's history, when there is any (3.x
    // ignores the section; a file without it leaves the history as it is).
    final events = await _store.localEvents.all();
    final publicEvents = [
      for (final event in events)
        if (!isPrivateLocalEvent(event, privateRoomKeys)) event,
    ];
    if (publicEvents.isNotEmpty) {
      sections[LocalEventStore.backupSection] = {
        'events': [for (final event in publicEvents) event.toJson()],
      };
    }
    if (includeSensitiveData) {
      final current = await _store.webdav.current();
      sections['webdav'] = {
        'currentWebDavConfig': current == null ? '' : jsonEncode(current.toJson()),
        'webDavConfigs': [for (final config in await _store.webdav.all()) config.toJson()],
      };
      final secrets = _store.secrets;
      sections['cookie'] = {
        for (final site in secrets.cookieSites) '${site}Cookie': secrets.cookieFor(site),
        'douyuLtp0': secrets.read(SecretRefs.douyuLtp0) ?? '',
        'douyuDid': secrets.read(SecretRefs.douyuDid) ?? '',
        'bilibiliUid': _store.settings.get(Settings.bilibiliUid),
        'douyuCookieSavedAt': _store.settings.get(Settings.douyuCookieSavedAt),
        // The remembered sign-ins (V01.2) go where the cookies go; 3.x
        // ignores the key.
        for (final site in _store.accounts.sites)
          '$site${LegacySnapshot.accountsSuffix}': [for (final account in _store.accounts.of(site)) account.toJson()],
      };
    }
    return {'backupVersion': version, 'sensitiveDataIncluded': includeSensitiveData, ...sections};
  }

  /// The follows-only file: followed rooms and areas, nothing else (3.x
  /// `exportFavoriteSettings`).
  Future<Map<String, Object?>> exportFollows() async {
    final privateIdentities = await _privateIdentities();
    final privateRoomKeys = privateIdentities.roomKeys;
    final privateAreaKeys = privateIdentities.areaKeys;
    return {
      'backupVersion': version,
      'backupScope': 'favorites',
      'favorite': {
        'favoriteRooms': [
          for (final room in await _store.follows.all())
            if (!isPrivateLiveRoom(room) && !isPrivateRoomIdentity(room.identityKey, privateRoomKeys)) room.toJson(),
        ],
        'favoriteAreas': [
          for (final area in await _store.followAreas.all())
            if (!SiteIds.descriptorOf(area.platform).isPrivate && !privateAreaKeys.contains(area.identityKey))
              area.toJson(),
        ],
      },
    };
  }

  /// Restores a full backup. The whole file is read and checked first
  /// ([FormatException] before anything is written); then each part the
  /// file has replaces the stored one. Parts the file does not have stay as
  /// they are (3.x reset them to defaults). A follows-only file is refused
  /// here, as in 3.x. One restore at a time ([StateError]).
  Future<void> restoreAll(Map<String, Object?> json) => _exclusive(() async {
    if (json['backupScope'] == 'favorites') {
      throw const FormatException('Favorites-only backup requires favorites restore');
    }
    final snapshot = LegacySnapshot.fromBackup(json);
    final store = _store;
    final incomingEvents = LocalEventStore.inBackup(json);
    final localPrivateIdentities = await _privateIdentities();
    final privateRoomKeys = {
      ...localPrivateIdentities.roomKeys,
      ..._privateRoomKeysInSnapshot(snapshot, incomingEvents),
    };
    final currentFollows = await store.follows.all();
    final currentHistory = await store.history.all();
    final currentAreas = await store.followAreas.all();
    bool isPrivateEntry(LiveRoom room) =>
        isPrivateLiveRoom(room) || isPrivateRoomIdentity(room.identityKey, privateRoomKeys);
    final privateFollows = currentFollows.where(isPrivateEntry).toList();
    final privateHistory = currentHistory.where(isPrivateEntry).toList();
    final privateAreaKeys = {...localPrivateIdentities.areaKeys};
    final privateAreas = currentAreas
        .where((area) => SiteIds.descriptorOf(area.platform).isPrivate || privateAreaKeys.contains(area.identityKey))
        .toList();
    privateAreaKeys.addAll([for (final area in privateAreas) ?area.identityKey]);
    await store.settings.setAll(snapshot.settings);
    if (snapshot.follows case final rooms?) {
      await store.follows.replaceAll([
        ...privateFollows,
        for (final room in rooms)
          if (!isPrivateLiveRoom(room) && !isPrivateRoomIdentity(room.identityKey, privateRoomKeys)) room,
      ]);
    }
    if (snapshot.followAreas case final areas?) {
      await store.followAreas.replaceAll([
        ...privateAreas,
        for (final area in areas)
          if (!SiteIds.descriptorOf(area.platform).isPrivate && !privateAreaKeys.contains(area.identityKey)) area,
      ]);
    }
    if (snapshot.history case final rooms?) {
      await store.history.replaceAll([
        ...privateHistory,
        for (final room in rooms)
          if (!isPrivateLiveRoom(room) && !isPrivateRoomIdentity(room.identityKey, privateRoomKeys)) room,
      ]);
    }
    if (snapshot.blockedKeywords case final values?) await store.blockLists.replaceAll(BlockKind.keyword, values);
    if (snapshot.blockedUsers case final values?) await store.blockLists.replaceAll(BlockKind.user, values);
    if (snapshot.tags != null || snapshot.roomTags != null) {
      await _restoreTags(snapshot, privateRoomKeys);
    }
    if (snapshot.webdav case final configs?) {
      await store.webdav.replaceAll(
        configs,
        current: snapshot.currentWebDav == null ? null : WebDavConfig(name: snapshot.currentWebDav!, address: ''),
      );
    }
    if (snapshot.secrets case final secrets?) await store.secrets.writeAll(secrets);
    if (incomingEvents case final events?) {
      final currentEvents = await store.localEvents.all();
      final privateEvents = [
        for (final event in currentEvents)
          if (isPrivateLocalEvent(event, privateRoomKeys)) event,
      ];
      final publicEvents = [
        for (final event in events)
          if (!isPrivateLocalEvent(event, privateRoomKeys)) event,
      ]..sort((a, b) => b.at.compareTo(a.at));
      final publicLimit = LocalEventStore.limit - privateEvents.length;
      await store.localEvents.replaceAll([...privateEvents, if (publicLimit > 0) ...publicEvents.take(publicLimit)]);
    }
    // Added to the remembered sign-ins, never replacing them: the file's
    // current cookie is the current one, the others stay switchable.
    for (final MapEntry(key: site, value: accounts) in (snapshot.savedAccounts ?? const {}).entries) {
      await store.accounts.merge(site, accounts);
    }
  });

  /// Restores only the followed rooms and areas the file has; everything
  /// else stays (3.x `restoreFavoriteSettings`). Accepts full and
  /// follows-only files.
  Future<void> restoreFollows(Map<String, Object?> json) => _exclusive(() async {
    final version = json['backupVersion'];
    if (version != null && (version is! int || version < 1)) throw const FormatException('Invalid backup version');
    final favorite = version == null ? json : json['favorite'];
    if (favorite is! Map) throw const FormatException('Invalid backup section: favorite');
    if (!favorite.containsKey('favoriteRooms') && !favorite.containsKey('favoriteAreas')) {
      throw const FormatException('No favorite lists in backup');
    }
    final snapshot = LegacySnapshot.fromBackup({
      'backupVersion': 3,
      'favorite': {
        if (favorite.containsKey('favoriteRooms')) 'favoriteRooms': favorite['favoriteRooms'],
        if (favorite.containsKey('favoriteAreas')) 'favoriteAreas': favorite['favoriteAreas'],
      },
    });
    final currentFollows = await _store.follows.all();
    final currentAreas = await _store.followAreas.all();
    final localPrivateIdentities = await _privateIdentities();
    final privateRoomKeys = {
      ...localPrivateIdentities.roomKeys,
      for (final room in [...?snapshot.follows, ...?snapshot.history])
        if (isPrivateLiveRoom(room)) room.identityKey,
    };
    bool isPrivateEntry(LiveRoom room) =>
        isPrivateLiveRoom(room) || isPrivateRoomIdentity(room.identityKey, privateRoomKeys);
    final privateFollows = currentFollows.where(isPrivateEntry).toList();
    final privateAreaKeys = {...localPrivateIdentities.areaKeys};
    final privateAreas = currentAreas
        .where((area) => SiteIds.descriptorOf(area.platform).isPrivate || privateAreaKeys.contains(area.identityKey))
        .toList();
    privateAreaKeys.addAll([for (final area in privateAreas) ?area.identityKey]);
    if (snapshot.follows case final rooms?) {
      await _store.follows.replaceAll([
        ...privateFollows,
        for (final room in rooms)
          if (!isPrivateLiveRoom(room) && !isPrivateRoomIdentity(room.identityKey, privateRoomKeys)) room,
      ]);
    }
    if (snapshot.followAreas case final areas?) {
      await _store.followAreas.replaceAll([
        ...privateAreas,
        for (final area in areas)
          if (!SiteIds.descriptorOf(area.platform).isPrivate && !privateAreaKeys.contains(area.identityKey)) area,
      ]);
    }
  });

  Set<String> _privateRoomKeysInSnapshot(LegacySnapshot snapshot, List<LocalEvent>? events) {
    final keys = <String>{};
    for (final room in [...?snapshot.follows, ...?snapshot.history]) {
      if (isPrivateLiveRoom(room)) keys.add(room.identityKey);
    }
    for (final identity in snapshot.roomTags?.keys ?? const <String>[]) {
      final colon = identity.indexOf(':');
      if (colon > 0 && SiteIds.descriptorOf(identity.substring(0, colon)).isPrivate) {
        keys.add(
          LiveRoom.identityKeyFor(platform: identity.substring(0, colon), roomId: identity.substring(colon + 1)),
        );
      }
    }
    for (final event in events ?? const <LocalEvent>[]) {
      final platform = event.platform.trim();
      if (platform.isNotEmpty && event.roomId.trim().isNotEmpty && SiteIds.descriptorOf(platform).isPrivate) {
        keys.add(LiveRoom.identityKeyFor(platform: platform, roomId: event.roomId));
      }
    }
    return keys;
  }

  Set<String> _privateTagIds(Map<String, List<String>> assignments, Set<String> privateRoomKeys) => {
    for (final entry in assignments.entries)
      if (isPrivateRoomIdentity(entry.key, privateRoomKeys)) ...entry.value,
  };

  Future<void> _restoreTags(LegacySnapshot snapshot, Set<String> privateRoomKeys) async {
    final currentTags = await _store.tags.all();
    final currentAssignments = await _store.tags.assignments();
    final localPrivateTagIds = _privateTagIds(currentAssignments, privateRoomKeys);
    final incomingAssignments = snapshot.roomTags ?? const <String, List<String>>{};
    final incomingPrivateTagIds = _privateTagIds(incomingAssignments, privateRoomKeys);
    final privateTagIds = {...localPrivateTagIds, ...incomingPrivateTagIds};
    final localPrivateTags = [
      for (final tag in currentTags)
        if (localPrivateTagIds.contains(tag.id)) tag,
    ];
    final privateTagNames = {for (final tag in localPrivateTags) tag.name.toLowerCase()};
    final preservedLocalTags = [
      for (final tag in currentTags)
        if (localPrivateTagIds.contains(tag.id) || incomingPrivateTagIds.contains(tag.id)) tag,
    ];
    final incomingTags = snapshot.tags ?? currentTags;
    final tags = [
      for (final tag in incomingTags)
        if (!privateTagIds.contains(tag.id) && !privateTagNames.contains(tag.name.toLowerCase())) tag,
    ];
    final tagIds = {for (final tag in tags) tag.id};
    for (final tag in preservedLocalTags) {
      if (tagIds.add(tag.id)) tags.add(tag);
    }
    final keptTagIds = {for (final tag in tags) tag.id};
    final assignments = <String, List<String>>{};
    for (final entry in incomingAssignments.entries) {
      if (isPrivateRoomIdentity(entry.key, privateRoomKeys)) continue;
      final ids = [
        for (final id in entry.value)
          if (keptTagIds.contains(id) && !privateTagIds.contains(id)) id,
      ];
      if (ids.isNotEmpty) assignments[entry.key] = ids;
    }
    final preservedTagIds = {for (final tag in preservedLocalTags) tag.id};
    for (final entry in currentAssignments.entries) {
      if (isPrivateRoomIdentity(entry.key, privateRoomKeys)) {
        assignments[entry.key] = [
          for (final id in entry.value)
            if (keptTagIds.contains(id)) id,
        ];
      } else {
        final ids = [
          for (final id in entry.value)
            if (preservedTagIds.contains(id) && keptTagIds.contains(id)) id,
        ];
        if (ids.isEmpty) continue;
        final list = assignments.putIfAbsent(entry.key, () => []);
        for (final id in ids) {
          if (!list.contains(id)) list.add(id);
        }
      }
    }
    await _store.tags.replaceAll(tags, assignments);
  }

  Future<void> _exclusive(Future<void> Function() action) async {
    if (_restoring) throw StateError('A settings restore is already running');
    _restoring = true;
    try {
      await action();
    } finally {
      _restoring = false;
    }
  }

  /// Writes [data] to [file] safely: a `.part` file first, the old file kept
  /// as `.previous` until the new one is in place, an interrupted earlier
  /// replacement recovered first (3.x `_writeBackup`).
  static Future<void> writeFile(File file, Map<String, Object?> data) async {
    final staged = File('${file.path}.part');
    final previous = File('${file.path}.previous');
    await file.parent.create(recursive: true);
    if (previous.existsSync()) {
      if (file.existsSync()) {
        await previous.delete();
      } else {
        await previous.rename(file.path);
      }
    }
    if (staged.existsSync()) await staged.delete();
    try {
      await staged.writeAsString(const JsonEncoder.withIndent('  ').convert(data), flush: true);
      final hadPrevious = file.existsSync();
      if (hadPrevious) await file.rename(previous.path);
      try {
        await staged.rename(file.path);
      } on FileSystemException {
        if (hadPrevious && previous.existsSync() && !file.existsSync()) await previous.rename(file.path);
        rethrow;
      }
      if (previous.existsSync()) {
        try {
          await previous.delete();
        } on FileSystemException {
          // The new backup is in place; the next write cleans up.
        }
      }
    } on Object {
      if (staged.existsSync()) await staged.delete();
      rethrow;
    }
  }

  /// Reads a backup file; [FormatException] when it is not a JSON object.
  static Future<Map<String, Object?>> readFile(File file) async {
    final data = jsonDecode(await file.readAsString());
    if (data is! Map<String, Object?>) throw const FormatException('Not a backup file');
    return data;
  }
}
