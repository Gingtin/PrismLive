import 'package:live_core/live_core.dart';
import 'package:test/test.dart';

void main() {
  group('GlobalCategoryMapper', () {
    test('defaults daily launch to games', () {
      expect(GlobalCategory.dailyDefault, GlobalCategory.games);
      expect(GlobalCategory.fromCode('unknown'), GlobalCategory.games);
      expect(GlobalCategory.fromCode('music'), GlobalCategory.music);
    });

    test('maps platform-specific areas across Bilibili, Huya, Twitch, and FC2 Live', () {
      expect(
        GlobalCategoryMapper.classifyArea(
          const LiveArea(platform: SiteIds.bilibili, areaType: '2', typeName: '网游', areaId: '86', areaName: '英雄联盟'),
        ),
        GlobalCategory.games,
      );
      expect(
        GlobalCategoryMapper.classifyArea(
          const LiveArea(platform: SiteIds.bilibili, areaType: '1', typeName: '娱乐', areaId: '190', areaName: '舞见'),
        ),
        GlobalCategory.dance,
      );
      expect(
        GlobalCategoryMapper.classifyArea(
          const LiveArea(platform: SiteIds.huya, areaType: '8', typeName: '娱乐', areaId: '2165', areaName: '户外'),
        ),
        GlobalCategory.outdoor,
      );
      expect(
        GlobalCategoryMapper.classifyArea(
          const LiveArea(
            platform: SiteIds.twitch,
            areaType: 't1',
            typeName: 'IRL',
            areaId: '509658',
            areaName: 'Just Chatting',
            shortName: 'just-chatting',
          ),
        ),
        GlobalCategory.chatRadio,
      );
      expect(
        GlobalCategoryMapper.classifyArea(
          const LiveArea(
            platform: SiteIds.fc2Live,
            areaType: 'public',
            typeName: 'FC2 Live',
            areaId: '2',
            areaName: '游戏/作业',
          ),
        ),
        GlobalCategory.games,
      );
    });

    test('classifies rooms by area/title keywords and leaves IPTV unfiltered', () {
      final musicRoom = LiveRoom(roomId: '1', platform: SiteIds.douyu, title: '弹唱点歌', area: '音乐');
      final sportsRoom = LiveRoom(roomId: '2', platform: SiteIds.bilibili, title: 'NBA 常规赛', area: '篮球');
      final iptvRoom = LiveRoom(roomId: '3', platform: SiteIds.iptv, title: 'CCTV-1', area: '央视');

      expect(GlobalCategoryMapper.classifyRoom(musicRoom), GlobalCategory.music);
      expect(GlobalCategoryMapper.classifyRoom(sportsRoom), GlobalCategory.sports);
      expect(GlobalCategoryMapper.matchesRoom(iptvRoom, GlobalCategory.games), isTrue);
      expect(GlobalCategoryMapper.matchesRoom(musicRoom, GlobalCategory.games), isFalse);
      expect(GlobalCategoryMapper.matchesRoom(musicRoom, GlobalCategory.all), isTrue);
    });
  });
}
