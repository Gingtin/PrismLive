import 'package:flutter/material.dart';
import 'package:live_ui/src/icons/app_icons.dart';

/// Badge for user-added content that is visible only in private mode.
class PrivateBadge extends StatelessWidget {
  /// Creates a badge with a localized [label].
  const new({required this.label, super.key, this.compact = false, this.onTap});

  /// Localized private-content label.
  final String label;

  /// Whether to use the compact card layout.
  final bool compact;

  /// Optional action shown when the badge is tapped.
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final content = AnimatedContainer(
      duration: const Duration(milliseconds: 200),
      padding: EdgeInsets.symmetric(horizontal: compact ? 4 : 6, vertical: compact ? 1.5 : 2.5),
      decoration: BoxDecoration(color: scheme.primary, borderRadius: BorderRadius.circular(compact ? 4 : 6)),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Icon(AppIcons.privateContent, size: compact ? 10 : 12, color: scheme.onPrimary),
          const SizedBox(width: 2),
          Text(
            label,
            style: Theme.of(context).textTheme.labelSmall
                ?.copyWith(color: scheme.onPrimary, fontWeight: FontWeight.w600, letterSpacing: 0.2),
          ),
        ],
      ),
    );

    final badge = Tooltip(message: label, waitDuration: const Duration(milliseconds: 300), child: content);

    if (onTap == null) return badge;

    return MouseRegion(
      cursor: SystemMouseCursors.click,
      child: GestureDetector(onTap: onTap, behavior: HitTestBehavior.opaque, child: badge),
    );
  }
}
