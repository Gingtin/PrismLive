import 'dart:async';
import 'dart:io';

import 'package:live_iptv/src/model.dart';
import 'package:live_iptv/src/source_intake.dart';
import 'package:live_iptv/src/stream_probe.dart';
import 'package:live_net/live_net.dart';
import 'package:meta/meta.dart';

/// Injectable probe callback for testing or custom transport hooks.
typedef StreamLineProber = Future<StreamProbeResult> Function(AggregatedStreamLine line);

/// One candidate stream line paired with its health probe outcome and ranking score.
@immutable
final class RankedStreamLine {
  /// Creates a ranked line entry.
  const new({required this.line, required this.probe, required this.score});

  /// The underlying stream line metadata.
  final AggregatedStreamLine line;

  /// Health and latency probe result.
  final StreamProbeResult probe;

  /// Lower score means higher playback priority.
  final int score;
}

/// Result of probing and ranking all backup lines of an [AggregatedChannel].
@immutable
final class RankedChannelResult {
  /// Creates a ranked channel result.
  const new({required this.channel, required this.rankedLines, required this.ipv6Available});

  /// Channel with its [AggregatedChannel.lines] reordered by best playback priority.
  final AggregatedChannel channel;

  /// Detailed probe outcomes aligned with [AggregatedChannel.lines].
  final List<RankedStreamLine> rankedLines;

  /// Whether global IPv6 connectivity was active during ranking.
  final bool ipv6Available;

  /// Fastest playable line, or null if none verified live.
  RankedStreamLine? get bestPlayable => rankedLines.where((entry) => entry.probe.isPlayable).firstOrNull;
}

/// Probes and ranks multi-line channel backups by health, first-frame latency,
/// and dual-stack IPv4/IPv6 reachability.
abstract final class ChannelLineOptimizer {
  /// Maximum number of sticky last-known-good channel line entries retained in memory.
  static const int maxPreferredLines = 500;
  static final Map<String, String> _preferredLines = {};
  static int _consecutiveIpv6Failures = 0;
  static DateTime? _ipv6CooldownUntil;

  /// Records the last-known-good playback URL for a normalized channel key.
  static void recordPreferredLine(String channelKey, String url) {
    final key = channelKey.trim().toLowerCase();
    final trimmedUrl = url.trim();
    if (key.isEmpty || trimmedUrl.isEmpty) return;
    _preferredLines.remove(key);
    if (_preferredLines.length >= maxPreferredLines) {
      _preferredLines.remove(_preferredLines.keys.first);
    }
    _preferredLines[key] = trimmedUrl;
  }

  /// Returns the sticky last-known-good stream URL for [channelKey], if any.
  static String? preferredLineFor(String channelKey) => _preferredLines[channelKey.trim().toLowerCase()];

  /// Returns an unmodifiable snapshot of remembered preferred lines.
  static Map<String, String> preferredLinesSnapshot() => Map.unmodifiable(_preferredLines);

  /// Clears remembered sticky preferred stream lines.
  static void clearPreferredLines() => _preferredLines.clear();

  /// Records a real IPv6 probe outcome to demote unrouted public IPv6 interfaces.
  static void recordIpv6ProbeOutcome({required bool succeeded}) {
    if (succeeded) {
      _consecutiveIpv6Failures = 0;
      _ipv6CooldownUntil = null;
      return;
    }
    _consecutiveIpv6Failures++;
    if (_consecutiveIpv6Failures >= 3) {
      _ipv6CooldownUntil = DateTime.now().add(const Duration(minutes: 10));
    }
  }

  /// Clears recorded IPv6 failure cooldown state.
  static void resetIpv6Health() {
    _consecutiveIpv6Failures = 0;
    _ipv6CooldownUntil = null;
  }

  /// Lightweight local check for global IPv6 connectivity (non-loopback, non-link-local),
  /// honoring the circuit breaker when recent IPv6 probes failed repeatedly.
  ///
  /// Uses local network interface inspection only (zero external traffic).
  static Future<bool> hasGlobalIpv6() async {
    final cooldown = _ipv6CooldownUntil;
    if (cooldown != null && DateTime.now().isBefore(cooldown)) {
      return false;
    }
    try {
      final interfaces = await NetworkInterface.list(type: InternetAddressType.IPv6);
      for (final iface in interfaces) {
        for (final addr in iface.addresses) {
          if (!addr.isLoopback && !addr.isLinkLocal) {
            final lower = addr.address.toLowerCase();
            // Skip Unique Local Addresses (fc00::/7) when checking public IPv6 reachability
            if (!lower.startsWith('fc') && !lower.startsWith('fd')) {
              return true;
            }
          }
        }
      }
      return false;
    } on Object {
      return false;
    }
  }

  /// Probes all backup lines of [channel] with bounded concurrency and returns a
  /// reordered [RankedChannelResult].
  ///
  /// - When [ipv6Available] is `false`, literal IPv6 lines are demoted without wasting
  ///   probe sockets (unless [probeDemotedIpv6] is explicitly `true`).
  /// - Playable (`live`) lines are sorted strictly ascending by probe latency.
  /// - When [dropPermanentlyDead] is `true`, verified `dead` lines are pruned while
  ///   always keeping at least one fallback entry if every line failed.
  static Future<RankedChannelResult> rankChannelLines(
    AggregatedChannel channel, {
    required bool ipv6Available,
    LiveHttp? http,
    StreamLineProber? prober,
    int maxConcurrency = 4,
    bool dropPermanentlyDead = false,
    bool probeDemotedIpv6 = false,
  }) async {
    if (channel.lines.isEmpty) {
      return RankedChannelResult(channel: channel, rankedLines: const [], ipv6Available: ipv6Available);
    }

    final effectiveProber =
        prober ??
        (AggregatedStreamLine line) {
          if (http == null) {
            return Future.value(
              const StreamProbeResult(health: StreamHealth.unknown, message: 'No HTTP client supplied for probing'),
            );
          }
          final uri = Uri.tryParse(line.url);
          if (uri == null) {
            return Future.value(const StreamProbeResult(health: StreamHealth.dead, message: 'Invalid stream URL'));
          }
          return StreamProbe.probe(http, uri, headers: line.headers);
        };

    final concurrency = maxConcurrency < 1 ? 1 : maxConcurrency;
    final ranked = List<RankedStreamLine?>.filled(channel.lines.length, null);
    var nextIndex = 0;

    Future<void> worker() async {
      while (true) {
        final index = nextIndex;
        if (index >= channel.lines.length) return;
        nextIndex++;

        final line = channel.lines[index];
        final StreamProbeResult result;
        if (!ipv6Available && line.isIpv6 && !probeDemotedIpv6) {
          result = const StreamProbeResult(
            health: StreamHealth.unknown,
            message: 'Demoted: host has no global IPv6 connectivity',
          );
        } else {
          result = await effectiveProber(line);
        }

        ranked[index] = RankedStreamLine(
          line: line,
          probe: result,
          score: computeScore(line, result, ipv6Available: ipv6Available),
        );
      }
    }

    final preferredUrl = preferredLineFor(channel.normalizedKey);
    final workers = [for (var i = 0; i < concurrency && i < channel.lines.length; i++) worker()];
    await Future.wait(workers);

    for (final entry in ranked.nonNulls) {
      if (entry.line.isIpv6 && (ipv6Available || probeDemotedIpv6)) {
        recordIpv6ProbeOutcome(succeeded: entry.probe.isPlayable);
      }
    }

    var ordered =
        ranked.nonNulls
            .map(
              (entry) => RankedStreamLine(
                line: entry.line,
                probe: entry.probe,
                score: computeScore(
                  entry.line,
                  entry.probe,
                  ipv6Available: ipv6Available,
                  isPreferred: preferredUrl != null && entry.line.url == preferredUrl,
                ),
              ),
            )
            .toList()
          ..sort((a, b) => a.score.compareTo(b.score));
    if (dropPermanentlyDead && ordered.length > 1) {
      final surviving = ordered.where((r) => !r.probe.isPermanentlyDead).toList();
      if (surviving.isNotEmpty) {
        ordered = surviving;
      }
    }

    final updatedChannel = AggregatedChannel(
      normalizedKey: channel.normalizedKey,
      displayName: channel.displayName,
      group: channel.group,
      lines: List.unmodifiable([for (final r in ordered) r.line]),
      logo: channel.logo,
      tvgId: channel.tvgId,
    );

    return RankedChannelResult(
      channel: updatedChannel,
      rankedLines: List.unmodifiable(ordered),
      ipv6Available: ipv6Available,
    );
  }

  /// Counts how many [channels] point to literal IPv6 stream URLs.
  static int countIpv6Channels(Iterable<IptvChannel> channels) =>
      channels.where((c) => SourceIntakeEngine.isIpv6Url(c.entry.streamUrl)).length;

  /// Sorts saved playlist [channels] using probe [results] by health tier,
  /// first-frame latency, and IPv4/IPv6 reachability via [computeScore].
  static List<IptvChannel> sortPlaylistChannels(
    List<IptvChannel> channels,
    Map<String, StreamProbeResult> results, {
    required bool ipv6Available,
  }) {
    final scored = <(IptvChannel, int, int)>[];
    for (var i = 0; i < channels.length; i++) {
      final channel = channels[i];
      final url = channel.entry.streamUrl.trim();
      final probe = results[url] ?? const StreamProbeResult(health: StreamHealth.unknown);
      final line = AggregatedStreamLine(
        url: url,
        headers: channel.entry.httpHeaders,
        isIpv6: SourceIntakeEngine.isIpv6Url(url),
        isMulticast: SourceIntakeEngine.isMulticastUrl(url),
      );
      final channelKey = SourceIntakeEngine.normalizeChannelKey(channel.name);
      final isPreferred = channelKey.isNotEmpty && preferredLineFor(channelKey) == url;
      final score = computeScore(line, probe, ipv6Available: ipv6Available, isPreferred: isPreferred);
      scored.add((channel, score, i));
    }
    scored.sort((a, b) {
      final cmp = a.$2.compareTo(b.$2);
      return cmp != 0 ? cmp : a.$3.compareTo(b.$3);
    });
    return [for (final item in scored) item.$1];
  }

  /// Computes a deterministic priority score (lower is better).
  static int computeScore(
    AggregatedStreamLine line,
    StreamProbeResult probe, {
    required bool ipv6Available,
    bool isPreferred = false,
  }) {
    final healthTier = switch (probe.health) {
      StreamHealth.live => 0,
      StreamHealth.unknown => 100000,
      StreamHealth.offline => 200000,
      StreamHealth.dead => 300000,
    };

    // Demote IPv6 lines sharply when host lacks IPv6; slight bonus when IPv6 is healthy.
    final ipv6Penalty = line.isIpv6 ? (ipv6Available ? 0 : 50000) : 0;

    // Slight hysteresis bonus for the sticky last-known-good line to avoid CDN flapping.
    final stickyBonus = isPreferred && probe.health != StreamHealth.dead && probe.health != StreamHealth.offline
        ? -100
        : 0;

    // Latency in milliseconds (clamped to 0..30000) drives ordering within the same tier.
    final latencyMs = (probe.latency?.inMilliseconds ?? 15000).clamp(0, 30000);

    final protocolBias = line.isMulticast
        ? 500
        : line.url.toLowerCase().startsWith('https://')
        ? 0
        : 10;

    return healthTier + ipv6Penalty + stickyBonus + latencyMs + protocolBias;
  }
}
