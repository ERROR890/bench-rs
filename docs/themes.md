# Building a Dora Bench theme pack

A pack is a JSON file and optional image files. Start with the working
[Relay pack](../examples/themes/relay.json). In Settings → Appearance, open
the themes folder. Copy both `relay.json` and the [relay directory](../examples/themes/relay)
into it. Click Refresh and choose Relay. To make your own version, give the
copy a unique `id` and `name`. Keep a `vars` object, even if empty.

## Artwork

The `assets` object maps short names to image paths relative to the themes
folder. Use forward slashes, including on Windows. PNG, JPEG, WebP, GIF and
SVG are supported. Canvas artwork is static. Use transparent PNGs for
illustrations and self-contained SVGs with explicit dimensions for icons.
Missing files and paths outside this folder are ignored. Keep images small
because custom artwork travels with the workspace snapshot.

| Pack field | Effect |
| --- | --- |
| `logo` | Named asset replacing the sidebar logo in its original colors |
| `sidebar`, `panel` | Named textures covering the sidebar and cards. Use translucent artwork for legibility |
| `splash` | Optional launch image beside the title. Falls back to `loadingImage`, then the sidebar logo |
| `loadingTitle`, `loadingCaption` | Short plain text for the launch window |
| `headerLayout` | Use `"side"` for a character peeking over a rail, or `"cover"` for scenery. Use `"panorama"` to reserve room for the title and crop the sides of wide scenery as the window narrows |
| `headerFade` | Header art fades out on the left and right so it blends into the page. The top and bottom stay solid. Dora Moonrise leaves this off. Set `false` to keep a hard edge, or `true` to force the fade |

The existing `backgroundImage`, `headerImage` and `loadingImage` fields still
take direct paths. A user-selected background takes priority over wallpapers.

## Pages

Each key in `pages` accepts its own `vars` overrides and named assets for
`icon`, `wallpaper`, `panel`, `header` and `illustration`. A header appears
on Benchmarks by default. Give another page a header asset to enable it,
or set `header` to false to hide one. A page can override `headerLayout` and `headerFade`.

| Page key | Illustration placement |
| --- | --- |
| `benchmarks` | Beside the empty queue actions. Use `align: "right"` to swap sides |
| `builds` | Empty build history |
| `results` | Empty results panel |
| `settings` | Spare room in Appearance |
| `director`, `gates` | Space below the tables |

Outside the queue, `align` accepts `left`, `center` or `right`. The optional
`height` limits the illustration to 48–138 CSS pixels. The queue scales with
available width. Artwork doesn't intercept pointer input.

## Buttons and colors

Under `buttons`, define `primary`, `secondary`, `danger` and `navigation`.
Each maps `normal`, `hover`, `pressed` or `disabled` to an asset name.
Navigation also supports `selected`. Images stretch to fit. Leave room for
the app's labels and icons. Omitted states keep the normal artwork or
the built-in colors. Theme packs don't change what controls do.

Use `vars` for CSS variables such as `--accent`, `--bg-panel`, `--bg-sidebar`,
`--cta-gradient`, `--cta-text`, `--radius-card`, `--radius-ctrl`,
`--chart-current` and `--chart-reference`. See [the bundled palettes](../src-tauri/studio-themes.json)
for additional roles. Page overrides reset when leaving that page.

Test at 1080 × 700 with empty and populated tables. Switch away and back
with Ctrl+Shift+Page Down or Page Up. Restart with the pack pinned to test
the launch image.
