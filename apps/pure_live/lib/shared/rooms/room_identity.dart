import 'package:live_core/live_core.dart';
import 'package:live_iptv/live_iptv.dart';
import 'package:live_store/live_store.dart';
import 'package:pure_live/features/privacy/private_mode_manager.dart';
import 'package:pure_live/features/privacy/room_visibility.dart';

/// Resolves an externally supplied room against local privacy metadata.
typedef RoomPrivacyResolver = Future<LiveRoom?> Function(LiveRoom room);

/// Resolves [room] against follows, history and IPTV without network access.
///
/// Unknown rooms stay public. A known private room is rejected while private
/// mode is locked; when unlocked it is returned with [LiveRoom.isPrivate] set
/// so later navigation and sharing guards keep the classification.
Future<LiveRoom?> resolveRoomIdentity(LiveRoom room, {required LiveStore store, IptvLibrary? iptv}) async {
  try {
    final follow = await store.follows.find(room.platform, room.roomId);
    final history = (await store.history.all()).where((item) => item.hasSameIdentity(room)).firstOrNull;
    final records = <LiveRoom>[?follow, ?history];
    var iptvPrivate = false;

    if (room.platform == SiteIds.iptv && iptv != null) {
      final channel = await iptv.channel(room.roomId);
      if (channel != null) {
        final playlist = await iptv.playlist(channel.playlistId);
        iptvPrivate = channel.isPrivate || playlist?.isPrivate == true;
      }
    }

    final private = isPrivateRoom(room) || iptvPrivate || records.any(isPrivateRoom);
    if (private && !PrivateModeManager.instance.isUnlocked) return null;

    var resolved = room;
    for (final record in records) {
      resolved = resolved.mergeFrom(record);
    }
    return private && !resolved.isPrivate ? _withPrivateFlag(resolved) : resolved;
  } on Object {
    // A failed local lookup cannot prove that an outside room is public.
    return null;
  }
}

LiveRoom _withPrivateFlag(LiveRoom room) => LiveRoom(
  roomId: room.roomId,
  platform: room.platform,
  userId: room.userId,
  link: room.link,
  title: room.title,
  nick: room.nick,
  avatar: room.avatar,
  cover: room.cover,
  keyframe: room.keyframe,
  area: room.area,
  watching: room.watching,
  audienceMetricType: room.audienceMetricType,
  popularity: room.popularity,
  onlineViewers: room.onlineViewers,
  totalViewers: room.totalViewers,
  followers: room.followers,
  liveStatus: room.liveStatus,
  startedAt: room.startedAt,
  restriction: room.restriction,
  introduction: room.introduction,
  notice: room.notice,
  broadcastInfo: room.broadcastInfo,
  data: room.data,
  danmakuData: room.danmakuData,
  epgId: room.epgId,
  currentProgramme: room.currentProgramme,
  currentProgrammeDescription: room.currentProgrammeDescription,
  catchUp: room.catchUp,
  httpHeaders: room.httpHeaders,
  lastWatchedAt: room.lastWatchedAt,
  tagIds: room.tagIds,
  isPrivate: true,
);
