import 'package:live_iptv/src/model.dart';

final RegExp _nonWord = RegExp(r'[^a-zA-Z0-9+\u4e00-\u9fa5]');
final RegExp _lineSuffix = RegExp(r'\s*[-_]?\s*[\(\[（【]?(?:线路|Line)\s*\d+[\)\]）】]?\s*$', caseSensitive: false);
final RegExp _roomSuffix = RegExp(
  '(超高清|综合|高清|超清|标清|蓝光|中央|电视台|频道|1080p|720p|uhd|fhd|hd|sd|4k|8k)',
  caseSensitive: false,
);

bool _isAsciiDigit(int code) => code >= 0x30 && code <= 0x39;

/// Checks whether [needle] occurs inside [haystack] without splitting multi-digit
/// channel numbers (e.g. `cctv1` never matches `cctv10`/`cctv11`, and `cctv5`
/// never matches `cctv5+`).
bool _containsRespectingDigits(String haystack, String needle) {
  if (needle.isEmpty || haystack.length < needle.length) return false;
  final startsWithDigit = _isAsciiDigit(needle.codeUnitAt(0));
  final endsWithDigit = _isAsciiDigit(needle.codeUnitAt(needle.length - 1));
  var offset = 0;
  while (true) {
    final idx = haystack.indexOf(needle, offset);
    if (idx < 0) return false;
    final leftOk = !startsWithDigit || idx == 0 || !_isAsciiDigit(haystack.codeUnitAt(idx - 1));
    final end = idx + needle.length;
    final rightCode = end < haystack.length ? haystack.codeUnitAt(end) : -1;
    final rightOk = !endsWithDigit || rightCode < 0 || (!_isAsciiDigit(rightCode) && rightCode != 0x2B);
    if (leftOk && rightOk) return true;
    offset = idx + 1;
  }
}

/// Unique-only matching of playlist channels to the channels of one guide,
/// used when a playlist is imported (3.x `_ImportEpgIndex`): the answer never
/// depends on row order — a key that fits several guide channels matches
/// none.
final class GuideIndex {
  /// Indexes [channels] (all of one source).
  new(Iterable<EpgChannel> channels) {
    for (final channel in channels) {
      final id = channel.channelId.trim().toLowerCase();
      if (id.isNotEmpty) (_byId[id] ??= []).add(channel.key);
      final name = _indexName(channel.displayName);
      if (name.isNotEmpty) (_byName[name] ??= []).add(channel.key);
      final roomName = _roomName(channel.displayName);
      if (roomName.isNotEmpty) (_byRoomName[roomName] ??= []).add(channel.key);
    }
  }

  final _byId = <String, List<String>>{};
  final _byName = <String, List<String>>{};
  final _byRoomName = <String, List<String>>{};
  final _nameMatches = <String, String?>{};

  static String _indexName(String value) => value.replaceAll(_lineSuffix, '').toLowerCase().replaceAll(_nonWord, '');

  static String? _unique(List<String> keys) => keys.length == 1 ? keys.single : null;

  /// The guide channel key for [channel], or null.
  String? match(IptvChannel channel) {
    final tvgId = channel.entry.tvgId?.trim().toLowerCase();
    if (tvgId != null && _byId[tvgId] != null) return _unique(_byId[tvgId]!);
    if (_byId[channel.id.trim().toLowerCase()] case final legacy?) return _unique(legacy);
    final candidates = <String>[
      channel.name,
      if (channel.entry.tvgName case final tvgName?
          when tvgName.trim().isNotEmpty && tvgName.trim() != channel.name.trim())
        tvgName,
    ];
    for (final raw in candidates) {
      final hit = _matchName(raw);
      if (hit != null) return hit;
    }
    return null;
  }

  String? _matchName(String rawName) {
    final name = _indexName(rawName);
    if (name.isEmpty) return null;
    if (_nameMatches.containsKey(name)) return _nameMatches[name];
    if (_byName[name] case final exact?) return _nameMatches[name] = _unique(exact);
    final stripped = _roomName(rawName);
    if (stripped.isNotEmpty && _byRoomName[stripped] != null) {
      final exactRoom = _unique(_byRoomName[stripped]!);
      if (exactRoom != null) return _nameMatches[name] = exactRoom;
    }
    String? found;
    for (final MapEntry(:key, :value) in _byName.entries) {
      if (_containsRespectingDigits(name, key) || _containsRespectingDigits(key, name)) {
        if (found != null || value.length != 1) return _nameMatches[name] = null;
        found = value.single;
      }
    }
    if (found != null || stripped.isEmpty) return _nameMatches[name] = found;
    for (final MapEntry(:key, :value) in _byRoomName.entries) {
      if (_containsRespectingDigits(stripped, key) || _containsRespectingDigits(key, stripped)) {
        if (found != null || value.length != 1) return _nameMatches[name] = null;
        found = value.single;
      }
    }
    return _nameMatches[name] = found;
  }
}

/// The mapping changes for playlist [playlistId] against guide source
/// [sourceId] (3.x `_rebuildEpgMappings`): locked and hand-made mappings are
/// kept, automatic ones follow [GuideIndex], and automatic ones that no
/// longer match are deleted. Without channels or guide channels nothing
/// changes (missing data is no reason to drop saved mappings).
({List<EpgMapping> upserts, List<EpgMapping> deletes}) rebuildMappings({
  required String playlistId,
  required String sourceId,
  required List<IptvChannel> channels,
  required List<EpgChannel> guideChannels,
  required List<EpgMapping> previous,
}) {
  if (sourceId.isEmpty || channels.isEmpty || guideChannels.isEmpty) return (upserts: const [], deletes: const []);
  final byChannel = {for (final mapping in previous) mapping.channelId: mapping};
  final index = GuideIndex(guideChannels);
  final matched = <String>{};
  final upserts = <EpgMapping>[];
  for (final channel in channels) {
    final old = byChannel[channel.id];
    if (old != null && (old.locked || old.origin != EpgMapping.autoOrigin)) continue;
    final key = index.match(channel);
    if (key == null) continue;
    matched.add(channel.id);
    if (old?.epgChannelKey == key && old?.epgSourceId == sourceId) continue;
    upserts.add(EpgMapping(channelId: channel.id, playlistId: playlistId, epgChannelKey: key, epgSourceId: sourceId));
  }
  final deletes = [
    for (final old in previous)
      if (!old.locked && old.origin == EpgMapping.autoOrigin && !matched.contains(old.channelId)) old,
  ];
  return (upserts: upserts, deletes: deletes);
}

/// Pre-indexed guide resolver avoiding $O(N \times M)$ scans when resolving
/// rooms for an entire playlist.
final class GuideResolver {
  /// Indexes [guideChannels] belonging to [sourceId].
  new({required this.sourceId, required Iterable<EpgChannel> guideChannels}) {
    if (sourceId.isEmpty) return;
    for (final guide in guideChannels) {
      if (guide.sourceId == sourceId) {
        _byKey.putIfAbsent(guide.key, () => guide);
        (_byRawId[guide.channelId] ??= []).add(guide);
      }
      final lowerId = guide.channelId.trim().toLowerCase();
      if (lowerId.isNotEmpty) _byLowerId.putIfAbsent(lowerId, () => guide);
      final roomName = _roomName(guide.displayName);
      if (roomName.isNotEmpty) {
        _byRoomName.putIfAbsent(roomName, () => guide);
        _entries.add((guide: guide, roomName: roomName));
      }
    }
  }

  /// Guide source id this index serves.
  final String sourceId;

  final _byKey = <String, EpgChannel>{};
  final _byRawId = <String, List<EpgChannel>>{};
  final _byLowerId = <String, EpgChannel>{};
  final _byRoomName = <String, EpgChannel>{};
  final _entries = <({EpgChannel guide, String roomName})>[];
  final _nameCache = <String, String?>{};

  String? _resolveReference(String reference) {
    if (_byKey[reference] case final guide?) return guide.key;
    final raw = _byRawId[reference];
    return raw != null && raw.length == 1 ? raw.single.key : null;
  }

  /// Resolves the guide channel key for [channel], honouring [mapping].
  String? resolve(IptvChannel channel, {EpgMapping? mapping}) {
    if (sourceId.isEmpty) return null;
    if (mapping != null && mapping.epgSourceId == sourceId) {
      final resolved = _resolveReference(mapping.epgChannelKey);
      if (resolved != null || mapping.locked) return resolved;
    }
    if (_byKey.isEmpty && _byLowerId.isEmpty && _entries.isEmpty) return null;
    final tvgId = channel.entry.tvgId?.trim().toLowerCase();
    if (tvgId != null && tvgId.isNotEmpty) {
      if (_byLowerId[tvgId] case final hit?) return hit.key;
    }
    final candidates = <String>[
      channel.name,
      if (channel.entry.tvgName case final tvgName?
          when tvgName.trim().isNotEmpty && tvgName.trim() != channel.name.trim())
        tvgName,
    ];
    for (final rawName in candidates) {
      if (_resolveByName(rawName) case final hit?) return hit;
    }
    return null;
  }

  String? _resolveByName(String rawName) {
    final target = _roomName(rawName);
    if (target.isEmpty) return null;
    final cacheKey = '$target\x00${rawName.trim().toLowerCase()}';
    if (_nameCache.containsKey(cacheKey)) return _nameCache[cacheKey];
    if (_byRoomName[target] case final perfect?) {
      return _nameCache[cacheKey] = perfect.key;
    }
    final candidates = [
      for (final entry in _entries)
        if (_containsRespectingDigits(target, entry.roomName) || _containsRespectingDigits(entry.roomName, target))
          entry,
    ];
    if (candidates.isEmpty) return _nameCache[cacheKey] = null;
    if (candidates.length > 1) {
      candidates.sort(
        (a, b) => fuzzyScore(rawName, b.guide.displayName).compareTo(fuzzyScore(rawName, a.guide.displayName)),
      );
    }
    return _nameCache[cacheKey] = candidates.first.guide.key;
  }
}

/// The guide channel key a room of [channel] shows programmes from (3.x
/// `IptvSite._resolveEpgChannelId`), or null:
///
/// 1. a saved [mapping] to [sourceId] that still resolves (a locked one is
///    final even when its channel is gone);
/// 2. the first guide channel whose id equals `tvg-id` (case-insensitive);
/// 3. by name (or `tvg-name`): stripped of line/quality suffixes, respecting
///    digit boundaries and `+`, preferring an exact normalized match then the
///    highest fuzzy score.
String? resolveGuideChannel({
  required IptvChannel channel,
  required String sourceId,
  required List<EpgChannel> guideChannels,
  EpgMapping? mapping,
}) => GuideResolver(sourceId: sourceId, guideChannels: guideChannels).resolve(channel, mapping: mapping);

/// The key of the guide channel [reference] names inside source
/// [sourceId]: a key, or a raw guide id (3.x rooms and mappings from before
/// keys) when exactly one channel has it (3.x `resolveEpgChannelId`).
String? resolveGuideReference(String sourceId, String reference, Iterable<EpgChannel> guideChannels) {
  final matches = [
    for (final guide in guideChannels)
      if (guide.sourceId == sourceId && (guide.key == reference || guide.channelId == reference)) guide,
  ];
  for (final guide in matches) {
    if (guide.key == reference) return guide.key;
  }
  return matches.length == 1 ? matches.single.key : null;
}

String _roomName(String value) => value
    .replaceAll(_lineSuffix, '')
    .trim()
    .split(RegExp(r'\s+'))
    .first
    .toLowerCase()
    .replaceAll(_nonWord, '')
    .replaceAll(_roomSuffix, '')
    .trim();

/// 3.x `fuzzyMatch`: each word of [query] scores 1 when [text] contains it
/// and 0.5 when a word of [text] is more than 60 % similar (Dice
/// coefficient over letter pairs); any other word makes the score 0.
double fuzzyScore(String query, String text) {
  final split = RegExp(r'[\s,|]+');
  final tokens = query.toLowerCase().split(split).where((token) => token.isNotEmpty).toList();
  if (tokens.isEmpty) return 0;
  final blob = text.toLowerCase();
  final words = blob.split(split).where((word) => word.isNotEmpty).toList();
  var score = 0.0;
  for (final token in tokens) {
    if (blob.contains(token)) {
      score += 1;
      continue;
    }
    var best = 0.0;
    for (final word in words) {
      final similarity = diceCoefficient(token, word);
      if (similarity > best) best = similarity;
    }
    if (best <= 0.6) return 0;
    score += 0.5;
  }
  return score;
}

/// Dice's coefficient of the letter pairs of [a] and [b], whitespace
/// removed (`string_similarity`'s `compareTwoStrings`, which 3.x used).
double diceCoefficient(String a, String b) {
  final first = a.replaceAll(RegExp(r'\s+'), '');
  final second = b.replaceAll(RegExp(r'\s+'), '');
  if (first == second) return 1;
  if (first.length < 2 || second.length < 2) return 0;
  final pairs = <String, int>{};
  for (var i = 0; i < first.length - 1; i++) {
    final pair = first.substring(i, i + 2);
    pairs[pair] = (pairs[pair] ?? 0) + 1;
  }
  var shared = 0;
  for (var i = 0; i < second.length - 1; i++) {
    final pair = second.substring(i, i + 2);
    final count = pairs[pair] ?? 0;
    if (count > 0) {
      pairs[pair] = count - 1;
      shared++;
    }
  }
  return 2 * shared / (first.length + second.length - 2);
}
