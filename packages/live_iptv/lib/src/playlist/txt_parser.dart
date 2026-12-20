import 'package:live_iptv/src/model.dart';
import 'package:live_iptv/src/playlist/m3u_parser.dart';
import 'package:live_iptv/src/playlist/playlist_parse_result.dart';

/// Parses `name,url` playlists with `group,#genre#` lines (3.x `TxtParser`).
///
/// - Channels before the first genre line are in `Uncategorized`; genre
///   lines whose name contains `更新时间` or `提示` (notes, not groups) keep
///   the current group.
/// - A URL part may hold several sources split by `#`; each becomes an entry
///   named `name (线路N)`, numbered over the valid sources.
/// - Lines without a comma, with an empty side, or whose name starts with
///   `—` or `[` are skipped silently; invalid sources are dropped.
final class TxtParser {
  /// Creates a parser.
  const new();

  /// The group of channels before any genre line.
  static const String defaultGroup = 'Uncategorized';

  /// URL schemes accepted in TXT playlists.
  static const Set<String> schemes = {
    'http',
    'https',
    'rtmp',
    'rtmps',
    'rtsp',
    'rtsps',
    'rtp',
    'udp',
    'mms',
    'srt',
    'p2p',
  };

  static final RegExp _genre = RegExp(r',\s*#genre#\s*$', caseSensitive: false);

  /// Parses [content].
  PlaylistParseResult parse(String content) {
    final entries = <IptvEntry>[];
    var group = defaultGroup;
    for (final raw in content.split(RegExp(r'\r?\n'))) {
      final line = raw.trim();
      if (line.isEmpty) continue;
      if (_genre.hasMatch(line)) {
        final name = line.split(',').first.trim();
        if (name.isNotEmpty && !name.contains('更新时间') && !name.contains('提示')) group = name;
        continue;
      }
      final comma = line.indexOf(',');
      if (comma == -1 || comma == line.length - 1) continue;
      final name = line.substring(0, comma).trim();
      final urls = line.substring(comma + 1).trim();
      if (name.isEmpty || urls.isEmpty || name.startsWith('—') || name.startsWith('[')) continue;
      final valid = <({String url, String? label, Map<String, String> headers})>[];
      for (final source in urls.split('#')) {
        final parsed = parseAnnotatedStreamUrl(source);
        if (parsed.url.isEmpty || !isSupportedStreamUrl(parsed.url, schemes)) continue;
        valid.add(parsed);
      }
      for (var i = 0; i < valid.length; i++) {
        final item = valid[i];
        final entryName = valid.length > 1
            ? (item.label != null ? '$name (${item.label})' : '$name (线路${i + 1})')
            : name;
        entries.add(IptvEntry(name: entryName, streamUrl: item.url, groupTitle: group, httpHeaders: item.headers));
      }
    }
    return PlaylistParseResult(entries: entries);
  }
}
