import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:live_core/live_core.dart';
import 'package:pure_live/features/privacy/private_mode_manager.dart';

/// The app-wide private-mode state, shared by room lists and streams.
final privateModeProvider = Provider<PrivateModeManager>((ref) => PrivateModeManager.instance);

/// Changes whenever private mode locks or unlocks, so dependent streams rebuild.
final privateModeUnlockedProvider = Provider<bool>((ref) {
  final manager = ref.watch(privateModeProvider);
  void changed() => ref.invalidateSelf();
  manager.addListener(changed);
  ref.onDispose(() => manager.removeListener(changed));
  return manager.isUnlocked;
});

/// Runtime registry for dynamically loaded user-added private sites/plugins.
abstract final class DynamicPrivateRegistry {
  static final Set<String> _privateSites = <String>{};

  /// Marks a dynamically loaded [platformId] as private.
  static void register(String platformId) => _privateSites.add(platformId);

  /// Unregisters all dynamically loaded private platforms (called on lock).
  static void clear() => _privateSites.clear();

  /// Whether [platformId] was dynamically marked private.
  static bool contains(String platformId) => _privateSites.contains(platformId);
}

/// Whether [room] belongs to user-added private content.
bool isPrivateRoom(LiveRoom room) =>
    room.isPrivate ||
    SiteIds.descriptorOf(room.platform).isPrivate ||
    DynamicPrivateRegistry.contains(room.platform) ||
    room.effectiveRestriction == LiveRestriction.adult;

/// Whether [room] may be shown or used with the current private-mode state.
bool isRoomVisible(LiveRoom room, {bool? unlocked}) {
  if (unlocked ?? PrivateModeManager.instance.isUnlocked) return true;
  return !isPrivateRoom(room);
}

/// The rooms visible with the current private-mode state, in their order.
List<LiveRoom> visibleRooms(Iterable<LiveRoom> rooms, {bool? unlocked}) => [
  for (final room in rooms)
    if (isRoomVisible(room, unlocked: unlocked)) room,
];
