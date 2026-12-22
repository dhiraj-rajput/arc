import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/scheduler.dart';
import 'package:flutter/services.dart';
import 'package:go_router/go_router.dart';

import '../../../../data/models/arc_models.dart';
import '../../../../data/repositories/arc_repository.dart';
import 'dino_game.dart';
import 'snake_game.dart';

enum WaitingRoomGame { dino, snake }

/// Mobile & desktop Waiting Room featuring Dino Dash and Snake over a live transfer progress banner.
class WaitingRoomScreen extends StatefulWidget {
  const WaitingRoomScreen({super.key, required this.repository});

  final ArcRepository repository;

  @override
  State<WaitingRoomScreen> createState() => _WaitingRoomScreenState();
}

class _WaitingRoomScreenState extends State<WaitingRoomScreen>
    with SingleTickerProviderStateMixin {
  final FocusNode _gameFocusNode = FocusNode(debugLabel: 'waiting_room_game');
  late final Ticker _ticker;
  Duration _lastTick = Duration.zero;
  double _snakeAccum = 0;

  WaitingRoomGame _game = WaitingRoomGame.dino;
  DinoState _dino = DinoState(seed: 7);
  SnakeState _snake = SnakeState(seed: 42);
  bool _paused = false;

  @override
  void initState() {
    super.initState();
    _ticker = createTicker(_onTick)..start();
  }

  void _onTick(Duration elapsed) {
    if (!mounted || _paused) {
      _lastTick = elapsed;
      return;
    }
    final dt = ((elapsed - _lastTick).inMicroseconds / 1e6).clamp(0.0, 0.05);
    _lastTick = elapsed;
    if (dt <= 0) return;

    setState(() {
      if (_game == WaitingRoomGame.dino) {
        _dino.step(dt);
      } else {
        _snakeAccum += dt;
        if (_snakeAccum >= 0.16) {
          _snakeAccum = 0;
          _snake.tick();
        }
      }
    });
  }

  @override
  void dispose() {
    _ticker.dispose();
    _gameFocusNode.dispose();
    super.dispose();
  }

  void _restart() {
    setState(() {
      _paused = false;
      if (_game == WaitingRoomGame.dino) {
        _dino = DinoState(seed: DateTime.now().millisecondsSinceEpoch & 0xFFFF);
      } else {
        _snake = SnakeState(seed: DateTime.now().millisecondsSinceEpoch & 0xFFFF);
      }
    });
  }

  KeyEventResult _handleKey(FocusNode node, KeyEvent event) {
    if (!node.hasPrimaryFocus) return KeyEventResult.ignored;
    if (event is! KeyDownEvent && event is! KeyUpEvent) {
      return KeyEventResult.ignored;
    }
    final isDown = event is KeyDownEvent;
    if (_game == WaitingRoomGame.dino) {
      if (event.logicalKey == LogicalKeyboardKey.space ||
          event.logicalKey == LogicalKeyboardKey.arrowUp) {
        if (isDown) _dino.jump();
        return KeyEventResult.handled;
      }
      if (event.logicalKey == LogicalKeyboardKey.arrowDown) {
        _dino.setDuck(isDown);
        return KeyEventResult.handled;
      }
    } else if (isDown) {
      if (event.logicalKey == LogicalKeyboardKey.arrowUp) {
        _snake.turn(SnakeDirection.up);
        return KeyEventResult.handled;
      }
      if (event.logicalKey == LogicalKeyboardKey.arrowDown) {
        _snake.turn(SnakeDirection.down);
        return KeyEventResult.handled;
      }
      if (event.logicalKey == LogicalKeyboardKey.arrowLeft) {
        _snake.turn(SnakeDirection.left);
        return KeyEventResult.handled;
      }
      if (event.logicalKey == LogicalKeyboardKey.arrowRight) {
        _snake.turn(SnakeDirection.right);
        return KeyEventResult.handled;
      }
    }
    return KeyEventResult.ignored;
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final activeTransfer = widget.repository.transfers.cast<ArcTransferItem?>().firstWhere(
          (t) => t != null && t.isActive,
          orElse: () => null,
        );
    final score = _game == WaitingRoomGame.dino ? _dino.score : _snake.score;
    final over = _game == WaitingRoomGame.dino ? _dino.gameOver : _snake.gameOver;

    return Center(
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 760),
        child: ListView(
          padding: const EdgeInsets.all(20),
          children: [
            Wrap(
              spacing: 12,
              runSpacing: 8,
              alignment: WrapAlignment.spaceBetween,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Semantics(
                  header: true,
                  child: Text(
                    'Waiting Room',
                    style: Theme.of(context).textTheme.headlineSmall,
                  ),
                ),
                OutlinedButton.icon(
                  onPressed: () => context.go('/transfers'),
                  icon: const Icon(Icons.arrow_back),
                  label: const Text('Back to Transfers'),
                ),
              ],
            ),
            const SizedBox(height: 12),
            if (activeTransfer != null) ...[
              Card(
                child: Padding(
                  padding: const EdgeInsets.all(12),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        'Active transfer ${activeTransfer.transferId} · '
                        '${formatBytes(activeTransfer.bytesTransferred)} / '
                        '${formatBytes(activeTransfer.totalBytes)}',
                      ),
                      const SizedBox(height: 6),
                      LinearProgressIndicator(
                        value: activeTransfer.progress,
                        semanticsLabel:
                            'Active transfer ${activeTransfer.transferId} progress',
                        semanticsValue:
                            '${(activeTransfer.progress * 100).round()}%',
                      ),
                    ],
                  ),
                ),
              ),
              const SizedBox(height: 12),
            ],
            Wrap(
              spacing: 12,
              runSpacing: 8,
              alignment: WrapAlignment.spaceBetween,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                SegmentedButton<WaitingRoomGame>(
                  segments: const [
                    ButtonSegment(
                      value: WaitingRoomGame.dino,
                      label: Text('Dino Dash'),
                    ),
                    ButtonSegment(
                      value: WaitingRoomGame.snake,
                      label: Text('Snake'),
                    ),
                  ],
                  selected: {_game},
                  onSelectionChanged: (sel) => setState(() => _game = sel.first),
                ),
                Wrap(
                  spacing: 10,
                  runSpacing: 8,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    Text(
                      'Score: $score',
                      style: Theme.of(context).textTheme.titleMedium,
                    ),
                    OutlinedButton.icon(
                      onPressed: () => setState(() => _paused = !_paused),
                      icon: Icon(_paused ? Icons.play_arrow : Icons.pause),
                      label: Text(_paused ? 'Resume' : 'Pause'),
                    ),
                    OutlinedButton.icon(
                      onPressed: _restart,
                      icon: const Icon(Icons.replay),
                      label: const Text('Restart'),
                    ),
                  ],
                ),
              ],
            ),
            const SizedBox(height: 14),
            Focus(
              focusNode: _gameFocusNode,
              onKeyEvent: _handleKey,
              child: Semantics(
                label: _game == WaitingRoomGame.dino
                    ? 'Dino Dash game canvas'
                    : 'Snake game canvas',
                button: _game == WaitingRoomGame.dino,
                onTapHint: _game == WaitingRoomGame.dino ? 'jump' : null,
                child: AspectRatio(
                  aspectRatio: 16 / 9,
                  child: DecoratedBox(
                    decoration: BoxDecoration(
                      color: scheme.surfaceContainerHighest,
                      borderRadius: BorderRadius.circular(12),
                    ),
                    child: GestureDetector(
                      onTap: () {
                        _gameFocusNode.requestFocus();
                        if (_game == WaitingRoomGame.dino) {
                          _dino.jump();
                        }
                      },
                      child: CustomPaint(
                        painter: _game == WaitingRoomGame.dino
                            ? DinoPainter(
                                state: _dino,
                                primary: scheme.primary,
                                onSurface: scheme.onSurface,
                                errorColor: scheme.error,
                              )
                            : SnakePainter(
                                state: _snake,
                                snakeColor: scheme.primary,
                                foodColor: scheme.tertiary,
                                gridColor: scheme.outlineVariant,
                              ),
                      ),
                    ),
                  ),
                ),
              ),
            ),
            if (over) ...[
              const SizedBox(height: 10),
              Semantics(
                container: true,
                liveRegion: true,
                child: Row(
                  children: [
                    Icon(
                      Icons.error_outline,
                      color: scheme.error,
                      semanticLabel: 'Game over',
                    ),
                    const SizedBox(width: 8),
                    Expanded(
                      child: Text(
                        'Game Over — tap Restart to play again while your transfer finishes.',
                        style: TextStyle(color: scheme.error),
                      ),
                    ),
                  ],
                ),
              ),
            ],
            const SizedBox(height: 14),
            if (_game == WaitingRoomGame.dino)
              Wrap(
                spacing: 12,
                runSpacing: 8,
                children: [
                  FilledButton.icon(
                    key: const Key('dino_jump_btn'),
                    onPressed: _dino.jump,
                    icon: const Icon(Icons.arrow_upward),
                    label: const Text('Jump'),
                  ),
                  FilledButton.tonalIcon(
                    onPressed: () {
                      _dino.setDuck(true);
                      unawaited(
                        Future<void>.delayed(
                          const Duration(milliseconds: 320),
                          () {
                            if (mounted) _dino.setDuck(false);
                          },
                        ),
                      );
                    },
                    icon: const Icon(Icons.arrow_downward),
                    label: const Text('Duck'),
                  ),
                ],
              )
            else
              Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  IconButton.filledTonal(
                    constraints: const BoxConstraints(minWidth: 48, minHeight: 48),
                    tooltip: 'Move left',
                    onPressed: () => _snake.turn(SnakeDirection.left),
                    icon: const Icon(Icons.arrow_back),
                  ),
                  IconButton.filledTonal(
                    constraints: const BoxConstraints(minWidth: 48, minHeight: 48),
                    tooltip: 'Move up',
                    onPressed: () => _snake.turn(SnakeDirection.up),
                    icon: const Icon(Icons.arrow_upward),
                  ),
                  IconButton.filledTonal(
                    constraints: const BoxConstraints(minWidth: 48, minHeight: 48),
                    tooltip: 'Move down',
                    onPressed: () => _snake.turn(SnakeDirection.down),
                    icon: const Icon(Icons.arrow_downward),
                  ),
                  IconButton.filledTonal(
                    constraints: const BoxConstraints(minWidth: 48, minHeight: 48),
                    tooltip: 'Move right',
                    onPressed: () => _snake.turn(SnakeDirection.right),
                    icon: const Icon(Icons.arrow_forward),
                  ),
                ],
              ),
          ],
        ),
      ),
    );
  }
}
