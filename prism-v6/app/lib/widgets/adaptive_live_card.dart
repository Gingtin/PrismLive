import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../models/prism_models.dart';
import '../theme/prism_spring.dart';
import '../theme/prism_theme.dart';
import 'cinema_stage_artwork.dart';

/// Frameless high-craft squircle poster card supporting:
/// - `16:9` landscape & `4:5` portrait framing
/// - zero-wait press-down prefetch & cancel hooks
/// - optimistic follow heart toggle with spring pop
/// - interruptible inline `•••` spring expansion (radius `26 -> 32`)
/// - pixel lattice veil for private-space cover protection (zero blur cost)
class AdaptiveLiveCard extends StatefulWidget {
  const AdaptiveLiveCard({
    super.key,
    required this.item,
    required this.policy,
    required this.onTap,
    this.isTvMode = false,
    this.isExpanded = false,
    this.isRecording = false,
    this.onToggleExpand,
    this.onToggleFollow,
    this.onPrefetchStart,
    this.onPrefetchCancel,
    this.onAddToMultiView,
    this.onPlayAudioOnly,
    this.onMoveToSpace,
    this.onStartRecord,
    this.animateArtwork = true,
  });

  final LiveCardItem item;
  final ContentFilterPolicy policy;
  final VoidCallback onTap;
  final bool isTvMode;
  final bool isExpanded;
  final bool isRecording;
  final VoidCallback? onToggleExpand;
  final VoidCallback? onToggleFollow;
  final VoidCallback? onPrefetchStart;
  final VoidCallback? onPrefetchCancel;
  final VoidCallback? onAddToMultiView;
  final VoidCallback? onPlayAudioOnly;
  final VoidCallback? onMoveToSpace;
  final VoidCallback? onStartRecord;
  final bool animateArtwork;

  @override
  State<AdaptiveLiveCard> createState() => _AdaptiveLiveCardState();
}

class _AdaptiveLiveCardState extends State<AdaptiveLiveCard>
    with SingleTickerProviderStateMixin {
  late final SpringValueController _expandCtrl;
  bool _revealed = false;
  bool _focused = false;

  @override
  void initState() {
    super.initState();
    _expandCtrl = SpringValueController(
      vsync: this,
      initialValue: widget.isExpanded ? 1.0 : 0.0,
      spring: PrismSprings.spatialDefault,
    );
  }

  @override
  void didUpdateWidget(covariant AdaptiveLiveCard oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.isExpanded != widget.isExpanded) {
      _expandCtrl.animateTo(
        widget.isExpanded ? 1.0 : 0.0,
        disableAnimations: MediaQuery.disableAnimationsOf(context),
      );
    }
  }

  @override
  void dispose() {
    _expandCtrl.dispose();
    super.dispose();
  }

  void _handleActivate() {
    final veiled =
        widget.item.contentRating == ContentRating.nsfw &&
        widget.policy.blurNsfwThumbnails &&
        !_revealed;
    if (veiled) {
      HapticFeedback.selectionClick();
      setState(() => _revealed = true);
      return;
    }
    widget.onTap();
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    final veiled =
        widget.item.contentRating == ContentRating.nsfw &&
        widget.policy.blurNsfwThumbnails &&
        !_revealed;
    final coverHeight = widget.item.aspect == AspectProfile.portrait9x16
        ? 212.0
        : 158.0;
    final coverUrl = widget.item.resolvedCoverUrl;

    return FocusableActionDetector(
      onShowFocusHighlight: (hasFocus) => setState(() => _focused = hasFocus),
      actions: <Type, Action<Intent>>{
        ActivateIntent: CallbackAction<ActivateIntent>(
          onInvoke: (_) {
            _handleActivate();
            return null;
          },
        ),
      },
      child: AnimatedBuilder(
        animation: _expandCtrl.controller,
        builder: (context, _) {
          final t = _expandCtrl.value;
          final clampedT = t.clamp(0.0, 1.0);
          final radius =
              PrismTheme.cardRadius +
              (PrismTheme.expandedCardRadius - PrismTheme.cardRadius) *
                  clampedT;
          final cardBg = Color.lerp(p.card, p.cardElevated, clampedT) ?? p.card;
          final borderColor = _focused
              ? p.pillActiveBg
              : Color.lerp(p.specularBorder, p.specularTop, clampedT * 0.45) ??
                    p.specularBorder;

          return Transform.scale(
            scale: _focused ? (widget.isTvMode ? 1.04 : 1.02) : 1.0,
            child: PrismOpticalSurface(
              color: cardBg,
              radius: radius,
              borderColor: borderColor,
              elevatedShadow: !p.isLight,
              child: Column(
                mainAxisSize: MainAxisSize.min,
                children: [
                  ExpressivePressable(
                    onTap: _handleActivate,
                    onLongPress: widget.onToggleExpand,
                    onPrefetchDown: widget.onPrefetchStart,
                    onPrefetchCancel: widget.onPrefetchCancel,
                    child: ClipRRect(
                      borderRadius: BorderRadius.vertical(
                        top: Radius.circular(radius),
                      ),
                      child: SizedBox(
                        height: coverHeight,
                        width: double.infinity,
                        child: Stack(
                          fit: StackFit.expand,
                          children: [
                            if (!veiled && coverUrl != null)
                              Image.network(
                                coverUrl,
                                headers: coverHeadersFor(
                                  widget.item.platformId,
                                  coverUrl,
                                ),
                                gaplessPlayback: true,
                                fit: BoxFit.cover,
                                frameBuilder: (_, child, frame, wasSync) =>
                                    wasSync || frame != null
                                    ? child
                                    : CinemaStageArtwork(
                                        scene: widget.item.resolvedScene,
                                        animate: widget.animateArtwork,
                                      ),
                                errorBuilder: (_, __, ___) =>
                                    CinemaStageArtwork(
                                      scene: widget.item.resolvedScene,
                                      animate: widget.animateArtwork,
                                    ),
                              )
                            else
                              CinemaStageArtwork(
                                scene: widget.item.resolvedScene,
                                animate: widget.animateArtwork,
                                pixelVeil: veiled,
                              ),
                            // Smooth editorial bottom scrim
                            DecoratedBox(
                              decoration: BoxDecoration(
                                gradient: LinearGradient(
                                  begin: Alignment.topCenter,
                                  end: Alignment.bottomCenter,
                                  stops: const [0.0, 0.42, 1.0],
                                  colors: [
                                    Colors.black.withValues(alpha: 0.25),
                                    Colors.transparent,
                                    Colors.black.withValues(alpha: 0.80),
                                  ],
                                ),
                              ),
                            ),
                            // Minimalist top pills
                            Positioned(
                              top: 12,
                              left: 12,
                              right: 12,
                              child: Row(
                                mainAxisAlignment:
                                    MainAxisAlignment.spaceBetween,
                                children: [
                                  Flexible(
                                    child: _OverlayPill(
                                      child: Row(
                                        mainAxisSize: MainAxisSize.min,
                                        children: [
                                          if (widget.item.isLive) ...[
                                            Container(
                                              width: 6,
                                              height: 6,
                                              decoration: BoxDecoration(
                                                color: p.liveRed,
                                                shape: BoxShape.circle,
                                              ),
                                            ),
                                            const SizedBox(width: 6),
                                          ],
                                          Flexible(
                                            child: Text(
                                              widget.item.isLive
                                                  ? (widget
                                                            .item
                                                            .viewerLabel
                                                            .isEmpty
                                                        ? 'LIVE'
                                                        : widget
                                                              .item
                                                              .viewerLabel)
                                                  : '离线',
                                              maxLines: 1,
                                              overflow: TextOverflow.ellipsis,
                                              style: const TextStyle(
                                                color: Colors.white,
                                                fontSize: 12,
                                                fontWeight: FontWeight.w600,
                                                fontFeatures:
                                                    PrismTheme.tabularFeatures,
                                              ),
                                            ),
                                          ),
                                        ],
                                      ),
                                    ),
                                  ),
                                  const SizedBox(width: 8),
                                  Flexible(
                                    child: Row(
                                      mainAxisSize: MainAxisSize.min,
                                      children: [
                                        if (widget.isRecording) ...[
                                          _OverlayPill(
                                            child: Row(
                                              mainAxisSize: MainAxisSize.min,
                                              children: [
                                                Container(
                                                  width: 6,
                                                  height: 6,
                                                  decoration: BoxDecoration(
                                                    color: p.liveRed,
                                                    shape: BoxShape.circle,
                                                  ),
                                                ),
                                                const SizedBox(width: 4),
                                                const Text(
                                                  'REC',
                                                  style: TextStyle(
                                                    color: Colors.white,
                                                    fontSize: 10.5,
                                                    fontWeight: FontWeight.w800,
                                                  ),
                                                ),
                                              ],
                                            ),
                                          ),
                                          const SizedBox(width: 6),
                                        ],
                                        Flexible(
                                          child: _OverlayPill(
                                            child: Text(
                                              widget.item.displayPlatform,
                                              maxLines: 1,
                                              overflow: TextOverflow.ellipsis,
                                              style: const TextStyle(
                                                color: Colors.white,
                                                fontSize: 11,
                                                fontWeight: FontWeight.w700,
                                                letterSpacing: 0.6,
                                              ),
                                            ),
                                          ),
                                        ),
                                      ],
                                    ),
                                  ),
                                ],
                              ),
                            ),
                            if (veiled)
                              const Center(
                                child: _OverlayPill(
                                  child: Row(
                                    mainAxisSize: MainAxisSize.min,
                                    children: [
                                      Icon(
                                        Icons.lock_rounded,
                                        size: 13,
                                        color: Colors.white,
                                      ),
                                      SizedBox(width: 6),
                                      Text(
                                        '像素防窥 · 轻点揭开',
                                        style: TextStyle(
                                          color: Colors.white,
                                          fontSize: 12,
                                          fontWeight: FontWeight.w600,
                                        ),
                                      ),
                                    ],
                                  ),
                                ),
                              ),
                            // Editorial title anchored at bottom of poster
                            Positioned(
                              left: 14,
                              right: 14,
                              bottom: 12,
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.start,
                                mainAxisSize: MainAxisSize.min,
                                children: [
                                  if (widget.item.aspect ==
                                      AspectProfile.portrait9x16)
                                    const Padding(
                                      padding: EdgeInsets.only(bottom: 3),
                                      child: Text(
                                        '9:16 竖屏直拍',
                                        style: TextStyle(
                                          color: Color(0xCCFFFFFF),
                                          fontSize: 11,
                                          fontWeight: FontWeight.w600,
                                          letterSpacing: 0.2,
                                        ),
                                      ),
                                    ),
                                  Text(
                                    widget.item.title,
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style: const TextStyle(
                                      color: Colors.white,
                                      fontSize: 15.5,
                                      fontWeight: FontWeight.w700,
                                      letterSpacing: -0.2,
                                      height: 1.25,
                                    ),
                                  ),
                                ],
                              ),
                            ),
                          ],
                        ),
                      ),
                    ),
                  ),
                  // Minimalist editorial footer + monochrome spring drawer
                  Padding(
                    padding: const EdgeInsets.fromLTRB(12, 10, 10, 10),
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        Row(
                          children: [
                            Expanded(
                              child: GestureDetector(
                                behavior: HitTestBehavior.opaque,
                                onTap: _handleActivate,
                                child: Row(
                                  children: [
                                    _MonogramAvatar(
                                      label: widget.item.creatorName,
                                      accent: Color(
                                        widget.item.accentColorValue,
                                      ),
                                      imageUrl: veiled ? null : coverUrl,
                                      headers: coverHeadersFor(
                                        widget.item.platformId,
                                        coverUrl,
                                      ),
                                    ),
                                    const SizedBox(width: 8),
                                    Expanded(
                                      child: Text(
                                        '${widget.item.creatorName} · ${widget.item.specBadge}',
                                        maxLines: 1,
                                        overflow: TextOverflow.ellipsis,
                                        style: TextStyle(
                                          color: p.textMuted,
                                          fontSize: 12.5,
                                          fontWeight: FontWeight.w500,
                                          fontFeatures:
                                              PrismTheme.tabularFeatures,
                                        ),
                                      ),
                                    ),
                                  ],
                                ),
                              ),
                            ),
                            const SizedBox(width: 6),
                            _IconCircleButton(
                              semanticLabel: widget.item.isFollowed
                                  ? '取消关注'
                                  : '关注',
                              background: p.pillIdleBg,
                              icon: widget.item.isFollowed
                                  ? Icons.favorite_rounded
                                  : Icons.favorite_border_rounded,
                              iconColor: widget.item.isFollowed
                                  ? p.liveRed
                                  : p.textPrimary,
                              onTap: widget.onToggleFollow,
                            ),
                            const SizedBox(width: 6),
                            _IconCircleButton(
                              semanticLabel: widget.isExpanded
                                  ? '收起快捷操作'
                                  : '展开快捷操作',
                              background: widget.isExpanded
                                  ? p.pillActiveBg
                                  : p.pillIdleBg,
                              icon: Icons.more_horiz_rounded,
                              iconColor: widget.isExpanded
                                  ? p.pillActiveFg
                                  : p.textPrimary,
                              onTap: widget.onToggleExpand,
                            ),
                          ],
                        ),
                        if (t > 0.005)
                          ClipRect(
                            child: Align(
                              alignment: Alignment.topCenter,
                              heightFactor: t.clamp(0.0, 1.0),
                              child: Opacity(
                                opacity: t.clamp(0.0, 1.0),
                                child: Transform.translate(
                                  offset: Offset(0, (1.0 - t) * 8.0),
                                  child: Padding(
                                    padding: const EdgeInsets.only(top: 10),
                                    child: Container(
                                      padding: const EdgeInsets.only(top: 10),
                                      decoration: BoxDecoration(
                                        border: Border(
                                          top: BorderSide(
                                            color: p.divider,
                                            width: 1.0,
                                          ),
                                        ),
                                      ),
                                      child: Row(
                                        children: [
                                          Expanded(
                                            child: _TrayActionButton(
                                              icon: Icons.grid_view_rounded,
                                              label: '同屏',
                                              onTap: widget.onAddToMultiView,
                                            ),
                                          ),
                                          const SizedBox(width: 6),
                                          Expanded(
                                            child: _TrayActionButton(
                                              icon: Icons.headphones_rounded,
                                              label: '听播',
                                              onTap: widget.onPlayAudioOnly,
                                            ),
                                          ),
                                          const SizedBox(width: 6),
                                          Expanded(
                                            child: _TrayActionButton(
                                              icon: Icons.folder_outlined,
                                              label: '分组',
                                              onTap: widget.onMoveToSpace,
                                            ),
                                          ),
                                          const SizedBox(width: 6),
                                          Expanded(
                                            child: _TrayActionButton(
                                              icon: Icons
                                                  .fiber_manual_record_rounded,
                                              iconColor: p.liveRed,
                                              label: '直录',
                                              onTap: widget.onStartRecord,
                                            ),
                                          ),
                                        ],
                                      ),
                                    ),
                                  ),
                                ),
                              ),
                            ),
                          ),
                      ],
                    ),
                  ),
                ],
              ),
            ),
          );
        },
      ),
    );
  }
}

class _OverlayPill extends StatelessWidget {
  const _OverlayPill({required this.child});

  final Widget child;

  @override
  Widget build(BuildContext context) {
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 4.5),
      decoration: BoxDecoration(
        color: const Color(0x9408080C),
        borderRadius: BorderRadius.circular(PrismTheme.pillRadius),
        border: Border.all(
          color: Colors.white.withValues(alpha: 0.14),
          width: 0.8,
        ),
      ),
      child: child,
    );
  }
}

class _MonogramAvatar extends StatelessWidget {
  const _MonogramAvatar({
    required this.label,
    required this.accent,
    this.imageUrl,
    this.headers,
  });

  final String label;
  final Color accent;
  final String? imageUrl;
  final Map<String, String>? headers;

  String _glyph(String raw) {
    final trimmed = raw.trim();
    if (trimmed.isEmpty) return 'P';
    final first = trimmed.characters.first;
    final isAsciiAlnum = RegExp(r'^[A-Za-z0-9]$').hasMatch(first);
    if (isAsciiAlnum && trimmed.characters.length >= 2) {
      return trimmed.characters.take(2).string.toUpperCase();
    }
    return first.toUpperCase();
  }

  @override
  Widget build(BuildContext context) {
    final glyph = _glyph(label);
    final fallback = Container(
      width: 24,
      height: 24,
      alignment: Alignment.center,
      decoration: BoxDecoration(
        shape: BoxShape.circle,
        gradient: LinearGradient(
          begin: Alignment.topLeft,
          end: Alignment.bottomRight,
          colors: [
            accent.withValues(alpha: 0.90),
            accent.withValues(alpha: 0.45),
          ],
        ),
      ),
      child: Text(
        glyph,
        style: TextStyle(
          color: Colors.white,
          fontSize: glyph.length > 1 ? 9.5 : 11,
          fontWeight: FontWeight.w700,
        ),
      ),
    );
    if (imageUrl == null) return fallback;
    return ClipOval(
      child: SizedBox(
        width: 24,
        height: 24,
        child: Image.network(
          imageUrl!,
          headers: headers,
          gaplessPlayback: true,
          fit: BoxFit.cover,
          errorBuilder: (_, __, ___) => fallback,
        ),
      ),
    );
  }
}

class _IconCircleButton extends StatelessWidget {
  const _IconCircleButton({
    required this.semanticLabel,
    required this.background,
    required this.icon,
    required this.iconColor,
    required this.onTap,
  });

  final String semanticLabel;
  final Color background;
  final IconData icon;
  final Color iconColor;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    return Semantics(
      button: true,
      label: semanticLabel,
      child: ExpressivePressable(
        onTap: onTap,
        pressedScale: 0.90,
        child: Container(
          width: 34,
          height: 34,
          alignment: Alignment.center,
          decoration: BoxDecoration(color: background, shape: BoxShape.circle),
          child: Icon(icon, size: 17, color: iconColor),
        ),
      ),
    );
  }
}

class _TrayActionButton extends StatelessWidget {
  const _TrayActionButton({
    required this.icon,
    required this.label,
    required this.onTap,
    this.iconColor,
  });

  final IconData icon;
  final String label;
  final VoidCallback? onTap;
  final Color? iconColor;

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    return ExpressivePressable(
      onTap: onTap,
      pressedScale: 0.94,
      child: Container(
        padding: const EdgeInsets.symmetric(vertical: 9),
        decoration: BoxDecoration(
          color: p.pillIdleBg,
          borderRadius: BorderRadius.circular(16),
        ),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(icon, size: 16, color: iconColor ?? p.textPrimary),
            const SizedBox(height: 4),
            Text(
              label,
              style: TextStyle(
                color: p.textPrimary,
                fontSize: 12,
                fontWeight: FontWeight.w600,
              ),
            ),
          ],
        ),
      ),
    );
  }
}
