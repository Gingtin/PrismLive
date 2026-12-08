import 'package:live_core/src/live_area.dart';
import 'package:live_core/src/live_room.dart';
import 'package:live_core/src/sites.dart';
import 'package:live_core/src/source_descriptor.dart';

/// Unified cross-platform live content category taxonomy.
enum GlobalCategory {
  /// Gaming & esports (daily launch default).
  games('games', '游戏'),

  /// Singing, instruments, karaoke, DJ.
  music('music', '唱歌音乐'),

  /// Dance & choreography.
  dance('dance', '舞蹈'),

  /// Travel, IRL, outdoor, fishing, food walks.
  outdoor('outdoor', '旅游户外'),

  /// Just chatting, radio, ASMR, voice rooms.
  chatRadio('chat_radio', '闲聊电台'),

  /// Sports & live tournaments.
  sports('sports', '赛事体育'),

  /// Unfiltered / all categories.
  all('all', '全部');

  new(this.code, this.label);

  /// Stable persisted code.
  final String code;

  /// Default Chinese display label.
  final String label;

  /// Default category opened on daily launch and after Privacy Mode locks.
  static const GlobalCategory dailyDefault = GlobalCategory.games;

  /// Parses [code], falling back to [dailyDefault].
  static GlobalCategory fromCode(String? code) {
    for (final value in values) {
      if (value.code == code) return value;
    }
    return dailyDefault;
  }
}

/// Deterministic three-tier classifier mapping platform-specific [LiveArea] and
/// [LiveRoom] records into [GlobalCategory].
abstract final class GlobalCategoryMapper {
  static const Map<String, GlobalCategory> _twitchSlugs = {
    'just-chatting': GlobalCategory.chatRadio,
    'talk-shows-and-podcasts': GlobalCategory.chatRadio,
    'asmr': GlobalCategory.chatRadio,
    'music': GlobalCategory.music,
    'djs': GlobalCategory.music,
    'travel-and-outdoors': GlobalCategory.outdoor,
    'irl': GlobalCategory.outdoor,
    'sports': GlobalCategory.sports,
    'fitness-and-health': GlobalCategory.sports,
    'dance': GlobalCategory.dance,
  };

  static const List<String> _sportsKeywords = [
    '体育',
    '赛事',
    '足球',
    '篮球',
    'nba',
    'cba',
    '英超',
    '欧冠',
    '网球',
    'f1',
    '赛车',
    '搏击',
    '台球',
    '桌球',
    '高尔夫',
    'sports',
    'lpl',
    'kpl',
    'vct',
    'スポーツ',
  ];

  static const List<String> _danceKeywords = ['舞蹈', '热舞', '舞见', '宅舞', '街舞', '韩舞', 'dance', '댄스', 'ダンス'];

  static const List<String> _musicKeywords = [
    '唱歌',
    '音乐',
    '唱见',
    'k歌',
    '点歌',
    '乐器',
    '翻唱',
    '歌势',
    '好声音',
    'livehouse',
    'music',
    'singing',
    'karaoke',
    'dj',
    '音楽',
    '歌枠',
    '음악',
    '노래',
  ];

  static const List<String> _outdoorKeywords = [
    '户外',
    '旅游',
    '旅行',
    '自驾',
    '露营',
    '钓鱼',
    '路亚',
    '探店',
    '街拍',
    '徒步',
    '骑行',
    '美食探店',
    'outdoor',
    'travel',
    'irl',
    '外配信',
    '야외',
  ];

  static const List<String> _chatKeywords = [
    '闲聊',
    '电台',
    '杂谈',
    '聊天',
    '语音',
    '陪玩',
    'asmr',
    '助眠',
    '情感',
    '连麦',
    '播客',
    '脱口秀',
    '声优',
    '相声',
    '评书',
    'just chatting',
    'chat',
    'talk',
    'radio',
    'podcast',
    '雑談',
    'ラジオ',
    '소통',
    '보이는 라디오',
  ];

  static const List<String> _gameKeywords = [
    '游戏',
    '网游',
    '手游',
    '单机',
    '主机',
    '电竞',
    'fps',
    'moba',
    'rpg',
    'mmo',
    'acg',
    '沙盒',
    '棋牌',
    '桌游',
    '怀旧',
    'game',
    'gaming',
    'ゲーム',
    '게임',
    '英雄联盟',
    '王者荣耀',
    '和平精英',
    '绝地求生',
    '无畏契约',
    'cs2',
    'dota',
    '原神',
    '崩坏',
    '我的世界',
    '永劫无间',
    '穿越火线',
    '地下城',
    '魔兽世界',
    '炉石传说',
    '金铲铲',
    'apex',
    'valorant',
    'league of legends',
    'minecraft',
    'gta',
    'fortnite',
    'overwatch',
    'elden ring',
    'counter-strike',
    '三角洲',
    '黑神话',
  ];

  /// Classifies a platform [area] into a unified [GlobalCategory].
  static GlobalCategory classifyArea(LiveArea area) {
    final platform = area.platform.trim().toLowerCase();
    final areaType = area.areaType.trim().toLowerCase();
    final areaId = area.areaId.trim().toLowerCase();
    final slug = area.shortName.trim().toLowerCase();

    // Tier 1: Exact platform-scoped rules
    if (platform == SiteIds.bilibili) {
      if (areaType == '2' || areaType == '3' || areaType == '6') return GlobalCategory.games;
      if (areaType == '5') return GlobalCategory.chatRadio;
      if (areaType == '13') return GlobalCategory.sports;
    } else if (platform == SiteIds.huya) {
      if (areaType == '1' || areaType == '2' || areaType == '3') return GlobalCategory.games;
    } else if (platform == SiteIds.twitch) {
      if (_twitchSlugs[slug] case final mapped?) return mapped;
    } else if (platform == SiteIds.fc2Live) {
      if (areaId == '2') return GlobalCategory.games;
      if (areaId == '1' || areaId == '9') return GlobalCategory.chatRadio;
    }

    // Tier 2: Leaf keyword match, then parent typeName match
    final leaf = '${area.areaName} ${area.shortName}'.toLowerCase();
    if (_matchKeywords(leaf) case final matched?) return matched;

    final parent = area.typeName.toLowerCase();
    if (_matchKeywords(parent) case final matched?) return matched;

    // Tier 3: Platform descriptor fallback
    return _fallbackForPlatform(platform);
  }

  /// Classifies a [room] into a unified [GlobalCategory].
  static GlobalCategory classifyRoom(LiveRoom room) {
    final platform = room.platform.trim().toLowerCase();
    final areaText = (room.area ?? '').toLowerCase();
    if (areaText.isNotEmpty) {
      if (_twitchSlugs[areaText.replaceAll(' ', '-')] case final mapped?) return mapped;
      if (_matchKeywords(areaText) case final matched?) return matched;
    }

    final titleText = room.title.toLowerCase();
    if (titleText.isNotEmpty) {
      if (_matchKeywords(titleText) case final matched?) return matched;
    }

    return _fallbackForPlatform(platform);
  }

  /// Whether [room] matches the selected [filter] (IPTV and `all` always pass).
  static bool matchesRoom(LiveRoom room, GlobalCategory filter) {
    if (filter == GlobalCategory.all) return true;
    if (room.platform.trim().toLowerCase() == SiteIds.iptv) return true;
    return classifyRoom(room) == filter;
  }

  static GlobalCategory? _matchKeywords(String text) {
    if (_containsAny(text, _sportsKeywords)) return GlobalCategory.sports;
    if (_containsAny(text, _danceKeywords)) return GlobalCategory.dance;
    if (_containsAny(text, _musicKeywords)) return GlobalCategory.music;
    if (_containsAny(text, _outdoorKeywords)) return GlobalCategory.outdoor;
    if (_containsAny(text, _chatKeywords)) return GlobalCategory.chatRadio;
    if (_containsAny(text, _gameKeywords)) return GlobalCategory.games;
    return null;
  }

  static bool _containsAny(String text, List<String> keywords) {
    for (final k in keywords) {
      if (text.contains(k)) return true;
    }
    return false;
  }

  static GlobalCategory _fallbackForPlatform(String platform) {
    final desc = SiteIds.descriptorOf(platform);
    if (desc.categories.contains(SourceCategory.sports) && desc.categories.length == 1) {
      return GlobalCategory.sports;
    }
    if (desc.categories.contains(SourceCategory.audio) && !desc.categories.contains(SourceCategory.game)) {
      return GlobalCategory.chatRadio;
    }
    if (desc.categories.contains(SourceCategory.game)) {
      return GlobalCategory.games;
    }
    return GlobalCategory.all;
  }
}
