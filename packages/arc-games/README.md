# arc-games

The Waiting Room games of [Arc](../../docs/ARC-PLAN.md) (§8): Dino Dash and Snake.

```
bun run --cwd packages/arc-games play dino
bun run --cwd packages/arc-games play snake --wrap
```

`--simulate` adds keys that fake transfer events (`o` offer, `e` error, `t` complete, `f` failed),
and `--stats` prints frame rate and CPU use on exit. `--help` lists the other options.

## Parts

| File                       | Contents                                                                           |
| -------------------------- | ---------------------------------------------------------------------------------- |
| `game.ts`                  | Plugin API: pure `init` / `step` / `render` / `score` / `status`, fixed 60 Hz step |
| `dino.ts`, `snake.ts`      | The games                                                                          |
| `session.ts`               | Pause and resume rules, transfer events, overlays                                  |
| `canvas.ts`, `renderer.ts` | Cell buffer and synchronized cell-diff writer (ADR 0003)                           |
| `terminal.ts`              | 30 / 15 FPS (SSH), colour and Unicode detection, key decoding                      |
| `scores.ts`                | High scores in `highscores.json`                                                   |
| `play.ts`                  | Harness that runs a game in a terminal without the TUI                             |

## Hosting a game

Keep one `Session`. Pass keys, resizes and daemon events to `applyEvent`, call `advance` with the
elapsed time from a frame timer while `isTicking` is true, then `renderSession` and
`renderer.render(canvas, x, y)`. Both `applyEvent` and `advance` return effects for the host:
record a score, quit, cancel or retry the transfer, show the summary, or leave the game.

## Duck without key-up

Plain terminals report no key release. A single press of Down ducks for 600 ms, long enough to
bridge the keyboard's repeat delay; once repeats arrive, the duck ends 250 ms after the last one.
Hosts with real key events send `down` and `up` instead.
