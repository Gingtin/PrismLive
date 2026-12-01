import 'package:live_core/live_core.dart';
import 'package:live_iptv/live_iptv.dart';
import 'package:live_store/live_store.dart';

// The IPTV playlists in a full backup (new in v4, F.5a item 5): 3.x's
// backup carried the IPTV settings only (section `iptv`), so a new device or
// a reinstall had to import every playlist again. The section is
// `iptvLibrary` beside 3.x's `iptv`; 3.x and `BackupService` ignore it.

/// The backup section of the IPTV playlists and guide sources.
const String iptvLibrarySection = 'iptvLibrary';

/// The playlists of the backup section: one playlist with its channels (the
/// ids kept, so followed IPTV channels still match) and its guide mappings.
typedef IptvBackupPlaylist = ({IptvPlaylist playlist, List<IptvChannel> channels, List<EpgMapping> mappings});

/// What the section holds.
typedef IptvBackup = ({List<IptvBackupPlaylist> playlists, List<EpgSource> guides});

/// Private IPTV room and followed-area identities, including channels whose
/// old stored room JSON predates the private marker.
Future<PrivateContentIdentities> privateIptvIdentities(IptvLibrary library) async {
  final roomKeys = <String>{};
  final areaKeys = <String>{};
  for (final playlist in await library.playlists()) {
    for (final channel in await library.channels(playlist.id)) {
      if (!playlist.isPrivate && !channel.isPrivate) continue;
      roomKeys.add(LiveRoom.identityKeyFor(platform: SiteIds.iptv, roomId: channel.id));
      final areaKey = LiveArea.identityKeyFor(platform: SiteIds.iptv, areaId: channel.id, areaType: playlist.id);
      if (areaKey != null) areaKeys.add(areaKey);
    }
  }
  return (roomKeys: roomKeys, areaKeys: areaKeys);
}

/// The section of [library]: every playlist but the built-in hot one with
/// its channels and mappings, and the guide sources by name and address
/// (their programmes are fetched again by the next sync).
Future<Map<String, Object?>> exportIptvLibrary(IptvLibrary library) async => {
  'playlists': [
    for (final playlist in await library.playlists())
      if (!playlist.isHot && !playlist.isPrivate) await _playlistBackupJson(library, playlist),
  ],
  'guides': [for (final source in await library.guideSources()) _guideJson(source)],
};

Future<Map<String, Object?>> _playlistBackupJson(IptvLibrary library, IptvPlaylist playlist) async {
  final channels = (await library.channels(playlist.id)).where((channel) => !channel.isPrivate).toList();
  final kept = {for (final channel in channels) channel.id};
  return {
    ..._playlistJson(playlist),
    'channels': [for (final channel in channels) _channelJson(channel)],
    'mappings': [
      for (final mapping in await library.mappings(playlist.id))
        if (kept.contains(mapping.channelId)) _mappingJson(mapping),
    ],
  };
}

/// The section of a backup file, or null when the file has none (3.x's
/// files). Entries that cannot be read, and a playlist id met again, are
/// left out.
IptvBackup? iptvBackupIn(Map<String, Object?> json) {
  final section = json[iptvLibrarySection];
  if (section is! Map) return null;
  final playlists = <IptvBackupPlaylist>[];
  final seen = <String>{};
  for (final item in _maps(section['playlists'])) {
    final playlist = _playlist(item);
    if (playlist == null || playlist.isHot || playlist.isPrivate || !seen.add(playlist.id)) continue;
    final channels = <IptvChannel>[];
    for (final channel in _maps(item['channels'])) {
      final parsed = _channel(channel, playlist.id);
      if (parsed != null && !parsed.isPrivate) channels.add(parsed);
    }
    final kept = {for (final channel in channels) channel.id};
    final mappings = <EpgMapping>[];
    for (final mapping in _maps(item['mappings'])) {
      final parsed = _mapping(mapping, playlist.id);
      if (parsed != null && kept.contains(parsed.channelId)) mappings.add(parsed);
    }
    playlists.add((playlist: playlist, channels: channels, mappings: mappings));
  }
  return (playlists: playlists, guides: [for (final guide in _maps(section['guides'])) ?_guide(guide)]);
}

/// Applies [backup] to [library]: the playlists become the file's (the
/// built-in hot one stays), the guide sources the file has and the library
/// lacks (by id or address) are added without programmes.
Future<void> restoreIptvLibrary(IptvLibrary library, IptvBackup backup) async {
  final guides = await library.guideSources();
  for (final guide in backup.guides) {
    final known = guides.any((saved) => saved.id == guide.id || saved.source.trim() == guide.source.trim());
    if (!known) await library.saveGuide(guide, const [], const [], expected: null);
  }
  final incomingIds = {for (final entry in backup.playlists) entry.playlist.id};
  final privatePlaylistIds = <String>{};
  final privateChannels = <String, List<IptvChannel>>{};
  final privateMappings = <String, List<EpgMapping>>{};
  for (final saved in await library.playlists()) {
    if (saved.isHot) continue;
    if (saved.isPrivate) {
      privatePlaylistIds.add(saved.id);
      continue;
    }
    final channels = (await library.channels(saved.id)).where((channel) => channel.isPrivate).toList();
    if (channels.isEmpty) {
      await library.deletePlaylist(saved);
      continue;
    }
    final kept = {for (final channel in channels) channel.id};
    privateChannels[saved.id] = channels;
    privateMappings[saved.id] = (await library.mappings(saved.id))
        .where((mapping) => kept.contains(mapping.channelId))
        .toList();
    if (!incomingIds.contains(saved.id)) continue;
    await library.deletePlaylist(saved);
  }
  for (final (:playlist, :channels, :mappings) in backup.playlists) {
    if (playlist.isPrivate || privatePlaylistIds.contains(playlist.id)) continue;
    final keptPrivate = privateChannels[playlist.id] ?? const <IptvChannel>[];
    final privateIds = {for (final channel in keptPrivate) channel.id};
    final publicChannels = [
      for (final channel in channels)
        if (!channel.isPrivate && privateIds.add(channel.id)) channel,
    ];
    final publicIds = {for (final channel in publicChannels) channel.id};
    await library.savePlaylist(
      playlist,
      [...keptPrivate, ...publicChannels],
      expected: null,
      mappings: (
        upserts: [
          ...?privateMappings[playlist.id],
          for (final mapping in mappings)
            if (publicIds.contains(mapping.channelId)) mapping,
        ],
        deletes: const [],
      ),
    );
  }
}

Iterable<Map<Object?, Object?>> _maps(Object? value) =>
    value is List ? value.whereType<Map<Object?, Object?>>() : const [];

String? _string(Object? value) => value is String ? value : null;

int? _int(Object? value) => value is num ? value.toInt() : null;

double? _double(Object? value) => value is num ? value.toDouble() : null;

DateTime? _time(Object? value) => value is int ? DateTime.fromMillisecondsSinceEpoch(value) : null;

Map<String, Object?> _playlistJson(IptvPlaylist playlist) => {
  'id': playlist.id,
  'name': playlist.name,
  'format': playlist.format.name,
  'source': playlist.source,
  'sortOrder': playlist.sortOrder,
  'lastRefresh': playlist.lastRefresh?.millisecondsSinceEpoch,
  'createdAt': playlist.createdAt?.millisecondsSinceEpoch,
  'autoUpdate': playlist.autoUpdate,
  'isPrivate': playlist.isPrivate,
};

IptvPlaylist? _playlist(Map<Object?, Object?> json) {
  final id = _string(json['id'])?.trim() ?? '';
  final name = _string(json['name'])?.trim() ?? '';
  final format = IptvPlaylistFormat.fromType(_string(json['format']));
  if (id.isEmpty || name.isEmpty || format == null) return null;
  return IptvPlaylist(
    id: id,
    name: name,
    format: format,
    source: _string(json['source']) ?? '',
    sortOrder: _int(json['sortOrder']) ?? 0,
    lastRefresh: _time(json['lastRefresh']),
    createdAt: _time(json['createdAt']),
    autoUpdate: json['autoUpdate'] != false,
    isPrivate: json['isPrivate'] == true || json['isNsfw'] == true,
  );
}

Map<String, Object?> _channelJson(IptvChannel channel) {
  final entry = channel.entry;
  return {
    'id': channel.id,
    'name': entry.name,
    'url': entry.streamUrl,
    'tvgId': entry.tvgId,
    'tvgName': entry.tvgName,
    'tvgLogo': entry.tvgLogo,
    'group': entry.groupTitle,
    'number': entry.channelNumber,
    'type': entry.streamType.name,
    'catchupMode': entry.catchupMode,
    'catchupSource': entry.catchupSource,
    'catchupDays': entry.catchupDays,
    'catchupCorrectionHours': entry.catchupCorrectionHours,
    'headers': entry.httpHeaders,
    'favorite': channel.favorite,
    'hidden': channel.hidden,
    'sortOrder': channel.sortOrder,
    'autoUpdate': channel.autoUpdate,
    'isPrivate': channel.isPrivate,
  };
}

IptvChannel? _channel(Map<Object?, Object?> json, String playlistId) {
  final id = _string(json['id'])?.trim() ?? '';
  final url = _string(json['url'])?.trim() ?? '';
  if (id.isEmpty || url.isEmpty) return null;
  final headers = json['headers'];
  return IptvChannel(
    id: id,
    playlistId: playlistId,
    entry: IptvEntry(
      name: _string(json['name']) ?? '',
      streamUrl: url,
      tvgId: _string(json['tvgId']),
      tvgName: _string(json['tvgName']),
      tvgLogo: _string(json['tvgLogo']),
      groupTitle: _string(json['group']),
      channelNumber: _int(json['number']),
      streamType: IptvStreamType.fromName(_string(json['type'])),
      catchupMode: _string(json['catchupMode']),
      catchupSource: _string(json['catchupSource']),
      catchupDays: _double(json['catchupDays']),
      catchupCorrectionHours: _double(json['catchupCorrectionHours']),
      isPrivate: json['isPrivate'] == true || json['isNsfw'] == true,
      httpHeaders: {
        if (headers is Map)
          for (final MapEntry(:key, :value) in headers.entries)
            if (key is String && value is String) key: value,
      },
    ),
    favorite: json['favorite'] == true,
    hidden: json['hidden'] == true,
    sortOrder: _int(json['sortOrder']) ?? 0,
    autoUpdate: json['autoUpdate'] != false,
  );
}

Map<String, Object?> _mappingJson(EpgMapping mapping) => {
  'channelId': mapping.channelId,
  'channelKey': mapping.epgChannelKey,
  'sourceId': mapping.epgSourceId,
  'origin': mapping.origin,
  'locked': mapping.locked,
};

EpgMapping? _mapping(Map<Object?, Object?> json, String playlistId) {
  final channel = _string(json['channelId']) ?? '';
  final key = _string(json['channelKey']) ?? '';
  final source = _string(json['sourceId']) ?? '';
  if (channel.isEmpty || key.isEmpty || source.isEmpty) return null;
  return EpgMapping(
    channelId: channel,
    playlistId: playlistId,
    epgChannelKey: key,
    epgSourceId: source,
    origin: _string(json['origin']) ?? EpgMapping.autoOrigin,
    locked: json['locked'] == true,
  );
}

Map<String, Object?> _guideJson(EpgSource source) => {
  'id': source.id,
  'name': source.name,
  'source': source.source,
  'lastRefresh': source.lastRefresh?.millisecondsSinceEpoch,
  'createdAt': source.createdAt?.millisecondsSinceEpoch,
  'autoUpdate': source.autoUpdate,
};

EpgSource? _guide(Map<Object?, Object?> json) {
  final id = _string(json['id'])?.trim() ?? '';
  final name = _string(json['name'])?.trim() ?? '';
  final source = _string(json['source'])?.trim() ?? '';
  if (id.isEmpty || name.isEmpty || source.isEmpty) return null;
  return EpgSource(
    id: id,
    name: name,
    source: source,
    lastRefresh: _time(json['lastRefresh']),
    createdAt: _time(json['createdAt']),
    autoUpdate: json['autoUpdate'] != false,
  );
}
