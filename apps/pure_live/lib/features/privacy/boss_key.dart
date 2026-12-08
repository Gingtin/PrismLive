import 'dart:async';

import 'package:flutter/material.dart';
import 'package:pure_live/app/commands.dart';
import 'package:pure_live/app/desktop/desktop_window.dart';
import 'package:pure_live/features/privacy/private_mode_manager.dart';
import 'package:pure_live/features/privacy/room_visibility.dart';
import 'package:pure_live/routes/app_navigator.dart';
import 'package:pure_live/routes/route_path.dart';

/// Boss Key handler: instantly mutes audio, stops playback, locks privacy,
/// navigates to home, and minimizes the window on desktop.
abstract final class BossKey {
  /// Triggers the Boss Key emergency action.
  static Future<void> trigger({BuildContext? context}) async {
    // 1. Instantly pause and mute active live room playback (never resume a paused room)
    try {
      final room = RoomCommands.current.value;
      if (room != null) {
        await room.pauseAndMute();
      }
    } on Object catch (_) {}

    // 2. Lock private mode and wipe volatile credentials
    DynamicPrivateRegistry.clear();
    PrivateModeManager.instance.lock();

    // 3. Return to clean initial home route
    try {
      AppNavigator.router.go(RoutePath.kInitial);
    } on Object catch (_) {}

    // 4. Minimize desktop window to taskbar/tray if running on desktop
    if (DesktopShell.supported) {
      try {
        await DesktopWindow.minimize();
      } on Object catch (_) {}
    }

    // 5. Clear dynamic private site bindings and return silently (no revealing toast)
    // DynamicPrivateRegistry is cleared via PrivateModeManager listeners if needed.
  }
}
