import 'dart:convert';
import 'dart:io';

import 'package:live_core/live_core.dart';
import 'package:live_net/live_net.dart';
import 'package:live_plugin_runtime/live_plugin_runtime.dart';
import 'package:test/test.dart';

final class _PluginFakeHttp implements LiveHttp {
  final List<LiveRequest> sentRequests = [];
  final Map<String, LiveResponse> responses = {};

  @override
  Future<LiveResponse> send(LiveRequest request) async {
    sentRequests.add(request);
    final match = responses[request.url.toString()];
    if (match != null) return match;
    return LiveResponse(
      status: 404,
      headers: const {},
      bodyBytes: utf8.encode('not found'),
    );
  }

  @override
  Future<LiveHttpResponse> get(
    Uri url, {
    Map<String, String>? headers,
    Duration? timeout,
    CancelToken? cancel,
    String? site,
  }) async {
    final res = await send(LiveRequest(site: site ?? 'test', url: url, headers: headers ?? const {}));
    return LiveHttpResponse(statusCode: res.status, headers: res.headers, bodyBytes: res.bodyBytes);
  }

  @override
  Future<LiveHttpResponse> getBytes(
    Uri url, {
    Map<String, String>? headers,
    Duration? timeout,
    CancelToken? cancel,
    String? site,
  }) => get(url, headers: headers, timeout: timeout, cancel: cancel, site: site);

  @override
  Future<LiveHttpResponse> post(
    Uri url, {
    Object? body,
    Map<String, String>? headers,
    Duration? timeout,
    CancelToken? cancel,
    String? site,
  }) async {
    final res = await send(LiveRequest(site: site ?? 'test', url: url, method: 'POST', headers: headers ?? const {}));
    return LiveHttpResponse(statusCode: res.status, headers: res.headers, bodyBytes: res.bodyBytes);
  }

  @override
  Future<LiveHttpResponse> head(
    Uri url, {
    Map<String, String>? headers,
    Duration? timeout,
    CancelToken? cancel,
    String? site,
  }) => throw UnimplementedError();
}

void main() {
  group('DeclarativeRuleEngine & PluginHostApi isolated auth', () {
    test('executes declarative JSON rules, injects cookie only for authDomains, and preserves isPrivate', () async {
      final fakeHttp = _PluginFakeHttp()
        ..responses['https://api.example.com/room/1001'] = LiveResponse(
          status: 200,
          headers: const {'set-cookie': 'secret=leak'},
          bodyBytes: utf8.encode(
            jsonEncode({
              'data': {
                'title': 'Private Show',
                'anchor': 'HostA',
                'status': 1,
                'streams': [
                  {'label': '1080P', 'url': 'https://cdn.example.com/1001.m3u8'},
                ],
              },
            }),
          ),
        )
        ..responses['https://cdn.example.com/check'] = LiveResponse(
          status: 200,
          headers: const {},
          bodyBytes: utf8.encode('{"ok":true}'),
        );

      final store = MemoryPluginStore();
      final manager = LivePluginManager(
        http: fakeHttp,
        store: store,
        cookieProvider: (id) => id == 'custom_priv' ? 'session=abc123' : null,
      );

      final bundleJson = jsonEncode({
        'manifest': {
          'id': 'custom_priv',
          'name': 'Custom Priv',
          'version': '1.0.0',
          'author': 'User',
          'allowedDomains': ['api.example.com', 'cdn.example.com'],
          'authDomains': ['api.example.com'],
          'requiresAuth': true,
          'isPrivate': true,
        },
        'rules': {
          'getRoomInfo': {
            'request': {'method': 'GET', 'url': 'https://api.example.com/room/{{roomId}}'},
            'map': {
              'title': r'$.data.title',
              'nick': r'$.data.anchor',
              'isLive': {'path': r'$.data.status', 'transform': 'toBool'},
            },
          },
          'getPlayQualities': {
            'request': {'method': 'GET', 'url': 'https://api.example.com/room/{{roomId}}'},
            'items': r'$.data.streams',
            'listMap': {
              'quality': r'$.label',
              'urls': [r'$.url'],
            },
          },
        },
      });

      final site = await manager.installFromJson(bundleJson, allowUntrusted: true);
      final room = await site.getRoomDetail(roomId: '1001');
      expect(room.title, 'Private Show');
      expect(room.nick, 'HostA');
      expect(room.liveStatus, LiveStatus.live);
      expect(room.isPrivate, isTrue);

      final qualities = await site.getPlayQualities(detail: room);
      expect(qualities.single.quality, '1080P');
      expect(qualities.single.urls.single, 'https://cdn.example.com/1001.m3u8');

      // Cookie was sent to authDomains (api.example.com)
      expect(fakeHttp.sentRequests.first.headers['Cookie'], 'session=abc123');

      // Cookie MUST NOT be sent to non-auth domain cdn.example.com
      final hostApi = site.sandbox.hostApi;
      final res = await hostApi.httpGet('https://cdn.example.com/check');
      expect(fakeHttp.sentRequests.last.headers.containsKey('Cookie'), isFalse);
      expect(res['headers'], isA<Map>());

      // Dynamic SiteRegistry mount & unmount
      final registry = SiteRegistry({});
      registry.registerDynamic(site.id, () => site);
      expect(registry.ids, contains('custom_priv'));
      expect(registry.maybeOf('custom_priv'), same(site));
      expect(registry.unregisterDynamic('custom_priv'), isTrue);
      expect(registry.ids, isNot(contains('custom_priv')));
    });

    test('DirectoryPluginStore & PluginInstaller restore non-private plugins only when locked', () async {
      final dir = await Directory.systemTemp.createTemp('plugin_store_test_');
      addTearDown(() => dir.delete(recursive: true));

      final store = DirectoryPluginStore(dir);
      final manager = LivePluginManager(store: store);

      final pubBundle = PluginInstaller.loadFromJson(
        jsonEncode({
          'manifest': {
            'id': 'pub_site',
            'name': 'Public Site',
            'version': '1.0.0',
            'author': 'User',
            'allowedDomains': ['example.com'],
            'isPrivate': false,
          },
          'rules': {
            'getRoomInfo': {
              'map': {'title': 'Demo', 'isLive': true},
            },
          },
        }),
        allowUntrusted: true,
      );
      final privBundle = PluginInstaller.loadFromJson(
        jsonEncode({
          'manifest': {
            'id': 'priv_site',
            'name': 'Private Site',
            'version': '1.0.0',
            'author': 'User',
            'allowedDomains': ['priv.example.com'],
            'isPrivate': true,
          },
          'rules': {
            'getRoomInfo': {
              'map': {'title': 'Secret', 'isLive': true},
            },
          },
        }),
        allowUntrusted: true,
      );

      await manager.installBundle(pubBundle);
      await manager.installBundle(privBundle);

      // Fresh manager with includePrivate: false only loads pub_site
      final restored = LivePluginManager(store: DirectoryPluginStore(dir));
      final loadedLocked = await restored.restoreInstalledPlugins(includePrivate: false);
      expect(loadedLocked.map((s) => s.id).toList(), ['pub_site']);

      // When unlocked (includePrivate: true), both load
      final loadedUnlocked = await restored.restoreInstalledPlugins(includePrivate: true);
      expect(loadedUnlocked.map((s) => s.id).toSet(), {'pub_site', 'priv_site'});
    });
  });
}
