/// Security checks and domain whitelist validation for live plugins.
library;

/// Exception thrown when a plugin attempts an unauthorized operation.
class PluginSecurityException implements Exception {
  /// Creates a [PluginSecurityException].
  const new(this.message);

  /// Human-readable explanation.
  final String message;

  @override
  String toString() => 'PluginSecurityException: $message';
}

/// Validates whether a target URL or domain is permitted by the plugin's manifest.
abstract final class DomainWhitelistValidator {
  static bool _isPrivateOrLoopbackHost(String host) {
    final clean = host.startsWith('[') && host.endsWith(']') ? host.substring(1, host.length - 1) : host;
    if (clean == 'localhost' || clean.endsWith('.localhost') || clean == '::1' || clean == '0.0.0.0') {
      return true;
    }
    final lower = clean.toLowerCase();
    if (lower.startsWith('fe80:') || lower.startsWith('fc') || lower.startsWith('fd')) {
      return true;
    }
    final parts = clean.split('.');
    if (parts.length == 4) {
      final a = int.tryParse(parts[0]);
      final b = int.tryParse(parts[1]);
      final c = int.tryParse(parts[2]);
      final d = int.tryParse(parts[3]);
      if (a != null && b != null && c != null && d != null && a >= 0 && b >= 0 && c >= 0 && d >= 0) {
        if (a == 127 || a == 10 || a == 0) return true;
        if (a == 169 && b == 254) return true;
        if (a == 172 && b >= 16 && b <= 31) return true;
        if (a == 192 && b == 168) return true;
      }
    }
    return false;
  }

  /// Checks whether [uri] is permitted under [allowedDomains].
  ///
  /// Matching rules:
  /// - Exact domain match (e.g. `api.live.com` matches `api.live.com` only).
  /// - Wildcard subdomain match (e.g. `*.live.com` or `.live.com` matches `sub.live.com` and `live.com`).
  /// - Wildcard `*` allows public hosts only (loopback, link-local, and RFC1918/ULA hosts are blocked).
  static bool isAllowed(Uri uri, List<String> allowedDomains) {
    if (allowedDomains.isEmpty) {
      return false;
    }

    final host = uri.host.toLowerCase().trim();
    if (host.isEmpty) {
      return false;
    }

    for (final domain in allowedDomains) {
      final clean = domain.toLowerCase().trim();
      if (clean == '*') {
        if (!_isPrivateOrLoopbackHost(host)) return true;
        continue;
      }
      if (clean.startsWith('*.')) {
        final suffix = clean.substring(2);
        if (host == suffix || host.endsWith('.$suffix')) {
          return true;
        }
      } else if (clean.startsWith('.')) {
        final suffix = clean.substring(1);
        if (host == suffix || host.endsWith('.$suffix')) {
          return true;
        }
      } else if (host == clean) {
        return true;
      }
    }

    return false;
  }

  /// Asserts that [uri] is permitted, throwing [PluginSecurityException] otherwise.
  static void assertAllowed(Uri uri, List<String> allowedDomains) {
    if (!isAllowed(uri, allowedDomains)) {
      throw PluginSecurityException(
        'Access to host "${uri.host}" is not permitted by plugin manifest allowedDomains: $allowedDomains',
      );
    }
  }
}
