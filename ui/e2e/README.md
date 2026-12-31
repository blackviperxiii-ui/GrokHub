# UI e2e harnesses

## Shots + color-share (LO-UI-1)

Screenshot and palette-share check for the Tauri shell. Vite serves `ui/` with a stubbed `__TAURI_INTERNALS__` (no real desktop). Playwright writes PNGs; `colorshare` counts red / amber / gray pixels.

```sh
cd ui
npx playwright install chromium
npm run shots          # → e2e/shots/*.png + manifest.json
npm run colorshare     # table; exit 1 when thresholds fail
```

Sizes: 1600×900 and 1100×720. Themes: Ops Dark and OLED Black. Screens: Chat, Home, Pulse, and every Settings sub-tab.

### Thresholds (locked palette, Nov 13 2026)

- red pixels ≥ amber pixels, on every screen except Home, where the XP bars and streak days stay amber by design
- amber ≤ 10% of the full frame (all pixels, including true-black panels) on every theme
- with `--baseline <dir>`, gray outline pixels ≤ 50% of that baseline’s gray count

LO-UI-2 / LO-UI-3 are expected to make color-share pass; on today’s amber-accent UI it will exit nonzero — that is the harness working.

```sh
SHOTS_OUT=e2e/shots npm run shots
npm run colorshare -- --dir e2e/shots
npm run colorshare -- --dir e2e/shots --baseline e2e/shots-before
```

The disabled CI workflows define a non-required `ui-shots` job (`continue-on-error: true`), split into three parallel parts with `SHOTS_PART=1/3` to `3/3`. Each part runs its share of the screens and fails if it skips one of its own; without `SHOTS_PART` one run does them all. Each part uploads its own `ui-shots-N` artifact.

## Notifications bell and toast layout (local-only)

`notifications-bell-shot.mjs` raises notices through the stubbed shell's events at 1280x720, 1920x1080, 2560x1440, and 3440x1440. It fails when a toast is not bottom-right, touches the bell or the composer, or shows while the bell or the Activity list is open.

```sh
cd ui
npm run shot:notifications-bell   # → e2e/shots/notifications-bell/*.png + metrics.json
```

## WebKit smoke + axe + screenshots (Order 0.171, local-only)

Playwright WebKit project under `e2e/pw/`: boots the stubbed shell, walks Chat / Home / Pulse / Settings with `@axe-core/playwright`, and keeps `toHaveScreenshot` baselines for first-run and the error card.

```sh
cd ui
npx playwright install webkit
npm run test:pw                 # smoke + axe + screenshot compare
npm run test:pw:update          # rewrite committed baselines
```

`composer-chips.spec.ts` measures the quick chips in the Chat composer from phone to ultrawide, and runs in Chromium too: `npm run test:pw -- composer-chips.spec.ts --project=chromium`.

Baselines live next to the specs as `*-snapshots/`. CI does not run this; proof is local.

## Other

- `npm run web` — Phase 5 web-app smoke against a mocked desktop
- `npm run smoke -- <binary>` — tauri-driver smoke against a built shell
