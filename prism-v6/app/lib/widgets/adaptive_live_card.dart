import 'dart:ui';
import 'package:flutter/cupertino.dart';
import 'package:flutter/material.dart';

import '../models/prism_models.dart';
import '../theme/apple_hig_theme.dart';

/// Adaptive Modern Apple HIG live card supporting 16:9 landscape, 9:16 portrait
/// (travel/dance/music), audio-only radio/podcast, single-node TV/desktop focus,
/// subtle hover elevation, and optional Gaussian blur for NSFW content.
class AdaptiveLiveCard extends StatefulWidget {
  const AdaptiveLiveCard({
    super.key,
    required this.item,
    required this.policy,
    required this.onTap,
    this.isTvMode = false,
  });

  final LiveCardItem item;
  final ContentFilterPolicy policy;
  final VoidCallback onTap;
  final bool isTvMode;

  @override
  State<AdaptiveLiveCard> createState() => _AdaptiveLiveCardState();
}

class _AdaptiveLiveCardState extends State<AdaptiveLiveCard> {
  bool _focused = false;
  bool _hovered = false;
  bool _revealed = false;

  double get _mediaAspectRatio {
    switch (widget.item.aspect) {
      case AspectProfile.portrait9x16:
        return 9 / 14;
      case AspectProfile.audioOnly:
        return 16 / 10;
      case AspectProfile.landscape16x9:
      case AspectProfile.auto:
        return 16 / 9;
    }
  }

  String get _domainBadge {
    switch (widget.item.domain) {
      case ContentDomainKind.travelOutdoor:
        return '旅行户外';
      case ContentDomainKind.musicPerformance:
        return '音乐现场';
      case ContentDomainKind.danceStage:
        return '舞蹈舞台';
      case ContentDomainKind.gamingEsports:
        return '游戏电竞';
      case ContentDomainKind.talkPodcast:
        return '播客访谈';
      case ContentDomainKind.liveTv:
        return '电视频道';
      case ContentDomainKind.slowLive:
        return '慢直播';
      case ContentDomainKind.custom:
        return '自定义';
    }
  }

  IconData get _aspectIcon {
    switch (widget.item.aspect) {
      case AspectProfile.portrait9x16:
        return CupertinoIcons.device_phone_portrait;
      case AspectProfile.audioOnly:
        return CupertinoIcons.headphones;
      default:
        return CupertinoIcons.play_fill;
    }
  }

  List<Color> get _gradientColors {
    switch (widget.item.domain) {
      case ContentDomainKind.travelOutdoor:
        return const [Color(0xFF1A4372), Color(0xFF2B7A5B)];
      case ContentDomainKind.musicPerformance:
        return const [Color(0xFF3A1C71), Color(0xFFD76D77)];
      case ContentDomainKind.danceStage:
        return const [Color(0xFF6B21A8), Color(0xFF2563EB)];
      case ContentDomainKind.slowLive:
        return const [Color(0xFF1F364D), Color(0xFF4B79A1)];
      case ContentDomainKind.liveTv:
        return const [Color(0xFF232526), Color(0xFF414345)];
      case ContentDomainKind.talkPodcast:
        return const [Color(0xFF2C3E50), Color(0xFF4CA1AF)];
      default:
        return const [Color(0xFF1E3C72), Color(0xFF2A5298)];
    }
  }

  void _handleActivate() {
    final shouldBlur = widget.item.contentRating == ContentRating.nsfw &&
        widget.policy.blurNsfwThumbnails &&
        !_revealed;
    if (shouldBlur) {
      setState(() => _revealed = true);
      return;
    }
    widget.onTap();
  }

  @override
  Widget build(BuildContext context) {
    final isDark = Theme.of(context).brightness == Brightness.dark;
    final shouldBlur = widget.item.contentRating == ContentRating.nsfw &&
        widget.policy.blurNsfwThumbnails &&
        !_revealed;
    final elevated = _focused || _hovered;
    final targetScale = _focused
        ? (widget.isTvMode ? 1.05 : 1.03)
        : (_hovered ? 1.015 : 1.0);

    return FocusableActionDetector(
      onShowFocusHighlight: (hasFocus) => setState(() => _focused = hasFocus),
      onShowHoverHighlight: (isHovered) => setState(() => _hovered = isHovered),
      actions: <Type, Action<Intent>>{
        ActivateIntent: CallbackAction<ActivateIntent>(
          onInvoke: (_) {
            _handleActivate();
            return null;
          },
        ),
      },
      child: AnimatedScale(
        scale: targetScale,
        duration: const Duration(milliseconds: 180),
        curve: Curves.easeOutCubic,
        child: AnimatedContainer(
          duration: const Duration(milliseconds: 180),
          curve: Curves.easeOutCubic,
          decoration: BoxDecoration(
            borderRadius: BorderRadius.circular(AppleHigTheme.cardRadius),
            boxShadow: elevated
                ? [
                    BoxShadow(
                      color: (_focused
                              ? AppleHigTheme.accentBlue
                              : Colors.black)
                          .withValues(alpha: _focused ? 0.28 : 0.14),
                      blurRadius: _focused ? 20 : 14,
                      offset: const Offset(0, 6),
                    ),
                  ]
                : const [],
          ),
          child: Material(
            color: Theme.of(context).colorScheme.surface,
            clipBehavior: Clip.antiAlias,
            shape: RoundedRectangleBorder(
              borderRadius: BorderRadius.circular(AppleHigTheme.cardRadius),
              side: BorderSide(
                color: _focused
                    ? AppleHigTheme.accentBlue
                    : (isDark
                        ? Colors.white.withValues(alpha: _hovered ? 0.18 : 0.08)
                        : Colors.black.withValues(alpha: _hovered ? 0.14 : 0.06)),
                width: _focused ? 2.2 : 1.0,
              ),
            ),
            child: InkWell(
              canRequestFocus: false,
              onTap: _handleActivate,
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  AspectRatio(
                    aspectRatio: _mediaAspectRatio,
                    child: Stack(
                      fit: StackFit.expand,
                      children: [
                        DecoratedBox(
                          decoration: BoxDecoration(
                            gradient: LinearGradient(
                              begin: Alignment.topLeft,
                              end: Alignment.bottomRight,
                              colors: _gradientColors,
                            ),
                          ),
                        ),
                        // Subtle bottom vignette for legibility
                        const DecoratedBox(
                          decoration: BoxDecoration(
                            gradient: LinearGradient(
                              begin: Alignment.topCenter,
                              end: Alignment.bottomCenter,
                              colors: [
                                Colors.transparent,
                                Color(0x66000000),
                              ],
                              stops: [0.55, 1.0],
                            ),
                          ),
                        ),
                        Center(
                          child: AnimatedOpacity(
                            opacity: elevated ? 0.92 : 0.45,
                            duration: const Duration(milliseconds: 180),
                            child: Container(
                              width: 44,
                              height: 44,
                              decoration: BoxDecoration(
                                color: Colors.black.withValues(alpha: 0.35),
                                shape: BoxShape.circle,
                                border: Border.all(
                                  color: Colors.white.withValues(alpha: 0.24),
                                ),
                              ),
                              child: Icon(
                                _aspectIcon,
                                color: Colors.white,
                                size: 20,
                              ),
                            ),
                          ),
                        ),
                        if (shouldBlur)
                          ClipRect(
                            child: BackdropFilter(
                              filter: ImageFilter.blur(sigmaX: 20, sigmaY: 20),
                              child: Container(
                                color: Colors.black.withValues(alpha: 0.48),
                                alignment: Alignment.center,
                                child: const Column(
                                  mainAxisSize: MainAxisSize.min,
                                  children: [
                                    Icon(
                                      CupertinoIcons.eye_slash_fill,
                                      color: Colors.white,
                                      size: 24,
                                    ),
                                    SizedBox(height: 6),
                                    Text(
                                      'NSFW · 轻触或按确认键显示',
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
                          ),
                        Positioned(
                          top: 10,
                          left: 10,
                          child: _CardPill(
                            child: Row(
                              mainAxisSize: MainAxisSize.min,
                              children: [
                                if (widget.item.isLive) ...[
                                  Container(
                                    width: 6,
                                    height: 6,
                                    decoration: const BoxDecoration(
                                      color: AppleHigTheme.liveCrimson,
                                      shape: BoxShape.circle,
                                    ),
                                  ),
                                  const SizedBox(width: 5),
                                ],
                                Text(
                                  _domainBadge,
                                  style: const TextStyle(
                                    color: Colors.white,
                                    fontSize: 11,
                                    fontWeight: FontWeight.w600,
                                  ),
                                ),
                              ],
                            ),
                          ),
                        ),
                        if (widget.item.viewerLabel.isNotEmpty)
                          Positioned(
                            bottom: 8,
                            right: 8,
                            child: _CardPill(
                              child: Text(
                                widget.item.viewerLabel,
                                style: const TextStyle(
                                  color: Colors.white,
                                  fontSize: 11,
                                  fontWeight: FontWeight.w600,
                                ),
                              ),
                            ),
                          ),
                      ],
                    ),
                  ),
                  Padding(
                    padding: const EdgeInsets.fromLTRB(12, 10, 12, 12),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          widget.item.title,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: Theme.of(context).textTheme.titleMedium,
                        ),
                        const SizedBox(height: 4),
                        Row(
                          children: [
                            Expanded(
                              child: Text(
                                '${widget.item.creatorName} · ${widget.item.platformId}',
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: Theme.of(context).textTheme.bodySmall,
                              ),
                            ),
                            if (widget.item.contentRating ==
                                    ContentRating.nsfw &&
                                _revealed)
                              GestureDetector(
                                onTap: () => setState(() => _revealed = false),
                                child: const Icon(
                                  CupertinoIcons.eye_slash,
                                  size: 14,
                                  color: AppleHigTheme.warmAmber,
                                ),
                              ),
                          ],
                        ),
                      ],
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

class _CardPill extends StatelessWidget {
  const _CardPill({required this.child});

  final Widget child;

  @override
  Widget build(BuildContext context) {
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
      decoration: BoxDecoration(
        color: Colors.black.withValues(alpha: 0.56),
        borderRadius: BorderRadius.circular(AppleHigTheme.pillRadius),
        border: Border.all(color: Colors.white.withValues(alpha: 0.12)),
      ),
      child: child,
    );
  }
}
