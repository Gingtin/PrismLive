import 'package:flutter/foundation.dart';
import 'package:live_core/live_core.dart';

/// Shared privacy visibility gate decoupled from `features/privacy/` so every
/// feature can check room visibility without violating cross-feature import rules.
///
/// Wired in `lib/app/app.dart` to `PrivateModeManager` and `DynamicPrivateRegistry`.
abstract final class RoomPrivacyGate {
  /// Incremented whenever the privacy lock state changes.
  static final ValueNotifier<int> revision = ValueNotifier<int>(0);

  /// Returns whether Privacy Mode is currently unlocked.
  static bool Function() isUnlocked = () => false;

  /// Returns whether `platformId` was dynamically registered as a private plugin.
  static bool Function(String platformId) isDynamicPrivatePlatform = (_) => false;

  /// Whether [room] is private or age-restricted (`LiveRestriction.adult`).
  static bool isPrivate(LiveRoom room) =>
      room.isPrivate ||
      SiteIds.descriptorOf(room.platform).isPrivate ||
      isDynamicPrivatePlatform(room.platform) ||
      room.effectiveRestriction == LiveRestriction.adult;

  /// Whether [room] is visible under the current Privacy Mode state.
  ///
  /// When locked: hides all private and `LiveRestriction.adult` rooms.
  /// When unlocked: lifts client-side restriction so user-authorized rooms open.
  static bool isVisible(LiveRoom room) => isUnlocked() || !isPrivate(room);

  /// Notifies listeners (e.g. discovery feeds) that visibility changed.
  static void notifyChanged() => revision.value++;
}
