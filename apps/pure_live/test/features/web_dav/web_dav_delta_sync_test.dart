import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:live_core/live_core.dart';
import 'package:live_net/live_net.dart';
import 'package:live_store/live_store.dart';
import 'package:pure_live/features/web_dav/web_dav_delta_sync.dart';
import 'package:pure_live/shared/backup/backup_data.dart';

import '../../support.dart';

const _server = WebDavConfig(name: 'sync', address: 'https://dav.test/dav/', username: 'u', password: 'p');
const _fastKdf = SyncKdfConfig.pbkdf2(iterations: 10000);

final class _MemoryDav implements LiveHttp {
  final Map<String, List<int>> files = {};
  final Set<String> dirs = {''};

  @override
  Future<LiveResponse> send(LiveRequest request) async {
    LiveResponse answer(int status, [List<int> bytes = const []]) =>
        LiveResponse(status: status, bytes: bytes, url: request.url);
    if (request.headers['authorization'] != 'Basic ${base64.encode(utf8.encode('u:p'))}') {
      return answer(401);
    }
    final key = [
      for (final segment in request.url.pathSegments)
        if (segment.isNotEmpty) segment,
    ].skip(1).join('/');

    switch (request.method) {
      case 'PROPFIND':
        if (!dirs.contains(key)) return answer(404);
        String href(String path, {required bool dir}) =>
            '/dav/${[for (final part in path.split('/'))
              if (part.isNotEmpty) Uri.encodeComponent(part)].join('/')}'
            '${dir && path.isNotEmpty ? '/' : ''}';
        bool child(String path) =>
            path != key &&
            (key.isEmpty
                ? !path.contains('/')
                : path.startsWith('$key/') && !path.substring(key.length + 1).contains('/'));
        final responses = StringBuffer()
          ..write(
            '<D:response><D:href>${href(key, dir: true)}</D:href>'
            '<D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop></D:propstat></D:response>',
          );
        if (request.headers['depth'] != '0') {
          for (final dir in dirs.where(child)) {
            responses.write(
              '<D:response><D:href>${href(dir, dir: true)}</D:href><D:propstat><D:prop>'
              '<D:resourcetype><D:collection/></D:resourcetype></D:prop></D:propstat></D:response>',
            );
          }
          for (final MapEntry(key: path, value: bytes) in files.entries.where((e) => child(e.key))) {
            responses.write(
              '<D:response><D:href>${href(path, dir: false)}</D:href><D:propstat><D:prop>'
              '<D:resourcetype/><D:getcontentlength>${bytes.length}</D:getcontentlength>'
              '</D:prop></D:propstat></D:response>',
            );
          }
        }
        return answer(
          207,
          utf8.encode('<?xml version="1.0"?><D:multistatus xmlns:D="DAV:">$responses</D:multistatus>'),
        );
      case 'MKCOL':
        if (dirs.contains(key)) return answer(405);
        final slash = key.lastIndexOf('/');
        final parent = slash < 0 ? '' : key.substring(0, slash);
        if (!dirs.contains(parent)) return answer(409);
        dirs.add(key);
        return answer(201);
      case 'PUT':
        final slash = key.lastIndexOf('/');
        final parent = slash < 0 ? '' : key.substring(0, slash);
        if (!dirs.contains(parent)) return answer(409);
        files[key] = List<int>.from(request.body ?? const []);
        return answer(201);
      case 'GET':
        final data = files[key];
        if (data == null) return answer(404);
        return answer(200, data);
      default:
        return answer(405);
    }
  }

  @override
  Future<LiveStreamedResponse> open(LiveRequest request) => throw UnimplementedError();

  @override
  void close() {}
}

void main() {
  test('two-device encrypted PLSYNC2 WebDAV delta sync merges public rooms and isolates private rooms', () async {
    final dav = _MemoryDav();
    final storeA = await LiveStore.memory(cipher: FakeCipher());
    final storeB = await LiveStore.memory(cipher: FakeCipher());
    addTearDown(() async {
      await storeA.close();
      await storeB.close();
    });

    await storeA.webdav.replaceAll([_server], current: _server);
    await storeB.webdav.replaceAll([_server], current: _server);

    final publicRoom = LiveRoom(roomId: '10086', platform: 'bilibili', title: 'Public Stream', nick: 'HostA');
    final privateRoom = LiveRoom(
      roomId: '99999',
      platform: 'bilibili',
      title: 'Secret Room',
      nick: 'PrivateHost',
      isPrivate: true,
    );
    await storeA.follows.add(publicRoom);
    await storeA.follows.add(privateRoom);

    final syncA = WebDavDeltaSyncService(storeA, dav, localFirstSyncManagerFor(storeA));
    final syncB = WebDavDeltaSyncService(storeB, dav, localFirstSyncManagerFor(storeB));

    // Device A pushes encrypted PLSYNC2 delta
    final push1 = await syncA.pushDelta(passphrase: 'StrongSyncPass!2026', kdfConfig: _fastKdf);
    expect(push1.skipped, isFalse);
    expect(push1.pushedFileName, isNotNull);
    expect(dav.files.length, 1);

    final uploadedBytes = dav.files.values.single;
    expect(utf8.decode(uploadedBytes.sublist(0, 7)), 'PLSYNC2');
    expect(utf8.decode(uploadedBytes, allowMalformed: true), isNot(contains('Public Stream')));
    expect(utf8.decode(uploadedBytes, allowMalformed: true), isNot(contains('Secret Room')));

    // Second push with no new changes skips upload
    final push2 = await syncA.pushDelta(passphrase: 'StrongSyncPass!2026', kdfConfig: _fastKdf);
    expect(push2.skipped, isTrue);
    expect(dav.files.length, 1);

    // Wrong passphrase on Device B fails without advancing pull watermark
    await expectLater(() => syncB.pullDeltas(passphrase: 'WrongPassphrase'), throwsA(isA<FormatException>()));

    // Correct passphrase on Device B pulls & merges only public room
    final pullB = await syncB.pullDeltas(passphrase: 'StrongSyncPass!2026');
    expect(pullB.pulledFiles, 1);
    expect(pullB.appliedChanges, 1);

    final followsB = await storeB.follows.all();
    expect(followsB.map((r) => r.roomId), ['10086']);
  });
}
