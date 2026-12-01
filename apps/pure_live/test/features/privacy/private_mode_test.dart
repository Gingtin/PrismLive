import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:live_core/live_core.dart';
import 'package:live_iptv/live_iptv.dart';
import 'package:pure_live/features/privacy/private_mode_manager.dart';
import 'package:pure_live/features/privacy/room_visibility.dart';

void main() {
  group('Private mode', () {
    final manager = PrivateModeManager.instance;

    const privateDescriptor = SourceDescriptor(
      id: 'user-private',
      name: '用户私密源',
      region: SourceRegion.other,
      categories: {SourceCategory.privateContent},
      networkMode: NetworkMode.direct,
      isPrivate: true,
    );

    setUp(() {
      manager
        ..lock()
        ..clearPin();
    });

    tearDown(manager.lock);

    test('is locked by default and ships no private sources', () {
      expect(manager.isUnlocked, isFalse);
      final descriptors = SiteIds.descriptors.values;
      expect(descriptors.where((descriptor) => descriptor.isPrivate), isEmpty);
      expect(descriptors.where((descriptor) => descriptor.categories.contains(SourceCategory.privateContent)), isEmpty);
      for (final id in [
        'chaturbate',
        'stripchat',
        'bongacams',
        'cam4',
        'myfreecams',
        'camsoda',
        'flirt4free',
        'streamate',
        'xlovecam',
        'dreamcam',
        'stripchatvr',
        'dreamcamvr',
        'sexchathu',
      ]) {
        expect(SiteIds.descriptors.containsKey(id), isFalse, reason: id);
      }
    });

    test('filters only user-added private descriptors while locked', () {
      final descriptors = [privateDescriptor, SiteIds.descriptorOf(SiteIds.bilibili)];
      expect(manager.filterDescriptors(descriptors), [descriptors.last]);

      manager.unlockForTesting();
      expect(manager.isUnlocked, isTrue);
      expect(manager.filterDescriptors(descriptors), descriptors);
    });

    test('ships no private IPTV presets', () {
      expect(IptvImporter.curatedPresets, isNotEmpty);
      for (final preset in IptvImporter.curatedPresets) {
        final text = '${preset.name} ${preset.url} ${preset.desc}'.toLowerCase();
        expect(text.contains('xxx'), isFalse);
        expect(text.contains('成人'), isFalse);
      }
    });

    test('room visibility uses the private room flag and restriction', () {
      final publicRoom = LiveRoom(platform: SiteIds.bilibili, roomId: '1');
      final privateRoom = LiveRoom(platform: SiteIds.bilibili, roomId: '2', isPrivate: true);
      final restrictedRoom = LiveRoom(platform: SiteIds.bilibili, roomId: '3', restriction: LiveRestriction.adult);
      expect(visibleRooms([publicRoom, privateRoom, restrictedRoom]), [publicRoom]);
      manager.unlockForTesting();
      expect(visibleRooms([publicRoom, privateRoom, restrictedRoom]), [publicRoom, privateRoom, restrictedRoom]);
    });

    test('PIN authentication uses a salted hash', () {
      expect(manager.hasPin, isFalse);
      expect(() => manager.setPin('123'), throwsArgumentError);
      expect(() => manager.setPin('abcdef'), throwsArgumentError);

      manager.setPin('654321');
      expect(manager.hasPin, isTrue);
      expect(manager.verifyPin('654321'), isTrue);
      expect(manager.verifyPin('123456'), isFalse);
      expect(manager.verifyPin('000000'), isFalse);

      manager.clearPin();
      expect(manager.hasPin, isFalse);
      expect(manager.verifyPin('654321'), isFalse);
    });

    test('locking wipes volatile tokens and thumbnails', () {
      final bytes = Uint8List.fromList([1, 2, 3, 4]);
      manager
        ..storeSandboxedToken('user-private', 'token')
        ..storeVolatileThumbnail('thumb', bytes);
      expect(manager.getSandboxedToken('user-private'), isNull);
      expect(manager.getVolatileThumbnail('thumb'), isNull);

      manager
        ..unlockForTesting()
        ..storeSandboxedToken('user-private', 'token')
        ..storeVolatileThumbnail('thumb', bytes);
      expect(manager.getSandboxedToken('user-private'), 'token');
      expect(manager.getVolatileThumbnail('thumb'), bytes);

      manager.lock();
      expect(manager.isUnlocked, isFalse);
      expect(manager.getSandboxedToken('user-private'), isNull);
      expect(manager.getVolatileThumbnail('thumb'), isNull);
    });
  });
}
