import 'package:live_iptv/src/model.dart';
import 'package:live_iptv/src/playlist/json_playlist_parser.dart';
import 'package:live_iptv/src/playlist/m3u_parser.dart';
import 'package:live_iptv/src/playlist/playlist_parse_result.dart';
import 'package:live_iptv/src/playlist/txt_parser.dart';

/// Parses [content] as [format]. When [baseUri] is supplied, relative M3U URLs are resolved against it.
PlaylistParseResult parsePlaylist(String content, IptvPlaylistFormat format, {Uri? baseUri}) => switch (format) {
  IptvPlaylistFormat.m3u => const M3uParser().parse(content, baseUri: baseUri),
  IptvPlaylistFormat.txt => const TxtParser().parse(content),
  IptvPlaylistFormat.json => const JsonPlaylistParser().parse(content),
};

/// The format of downloaded or pasted [content] (3.x's rules for URL and web
/// imports): `#EXTM3U` first is M3U; a `,#genre#` line or a `.txt` [path] is
/// TXT; `{...}` or `[...]` or a `.json` [path] is JSON; otherwise a `.m3u`/`.m3u8`
/// [path] is M3U, and anything else is not a playlist (null).
IptvPlaylistFormat? detectPlaylistFormat(String content, {String path = ''}) {
  var text = content.trim();
  if (text.startsWith('\uFEFF')) text = text.substring(1).trim();
  final byPath = IptvPlaylistFormat.fromPath(path);
  if (text.startsWith('#EXTM3U')) return IptvPlaylistFormat.m3u;
  if (text.startsWith('{') || text.startsWith('[')) return IptvPlaylistFormat.json;
  if (text.contains(',#genre#')) return IptvPlaylistFormat.txt;
  if (byPath != null) return byPath;
  return null;
}
