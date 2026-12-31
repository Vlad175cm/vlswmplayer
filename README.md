# vlswmplayer

English | [Русский](README.ru.md)

Hi, I'm **Vlad175cm**. This is my personal music player, written for the desktop
I actually use — [VLSWM](https://github.com/Vlad175cm/VLSWM), a minimal
black-and-white Wayland shell.

It plays SoundCloud without an account: type a query, press Enter, listen.
The interface is deliberately boring: only black and white, only square
corners, one monospace font. It should look like part of the shell, not like
a separate app on top of it.

![vlswmplayer](assets/vlswmplayer.png)

## What it does

- **ZEN** — my personal SoundCloud wave, built from the tracks I like. I take
  my ten latest likes as seeds, and for each seed I pull similar tracks through
  `/tracks/{id}/related`, the uploader's likes and the uploader's own tracks. A
  track becomes a candidate when at least two of those signals agree or it
  comes from the same artist. I keep the same artist out of the last ten and
  never repeat a track from my last 100 started tracks, which I persist in
  `zen_recent.json` so a full restart remembers them. When candidates run out I
  widen the seeds with older likes and forget the oldest part of the 100-track
  window. Responses are cached for 24 hours. It is my attempt at a Yandex
  Music "My Wave" for SoundCloud.
- **Search** SoundCloud tracks without logging in, through the same public
  `api-v2` endpoint the web player uses.
- **Streams instantly** — the resolved HLS stream goes straight to `mpv`,
  no download before playback.
- **Caches what you play and what ZEN looks up.** First play streams and
  downloads in the background; every next play starts from disk in well under
  a second. ZEN API responses live for 24 hours in memory and on disk.
- **Likes** — a local JSON list, a separate `LIKES` tab, `*` marker on rows.
- **Portable library** — the hamburger menu exports and imports likes as one
  JSON file, so the same library moves between Linux and iOS.
- **Follows the shell theme.** Reads the file VLSWM writes on `SUPER+T`, so the
  player flips between black and white together with the rest of the desktop.
- **Keyboard first**, mouse optional.

I removed the local-file uploader: the player is SoundCloud-only now.

## Screens

The ZEN wave, search results, the likes tab and the now-playing panel.
Everything is drawn with 1 px lines on a pure black or pure white background.

## Requirements

- Arch Linux (or an Arch-based distribution) on Wayland
- `mpv` — the playback engine
- `fuse2` — to run the AppImage

`yt-dlp` is bundled inside the AppImage, no separate installation needed.
JetBrainsMono Nerd Font is bundled too.

## Install

```bash
git clone https://github.com/Vlad175cm/vlswmplayer.git
cd vlswmplayer
./install.sh
```

`install.sh` downloads the latest release and puts everything in place:

- `~/.local/bin/vlswmplayer` — the AppImage itself, executable
- `~/.local/share/applications/vlswmplayer.desktop` — visible in rofi, wofi,
  quickshell and any other `.desktop` reader
- `~/.local/share/icons/hicolor/256x256/apps/vlswmplayer.png`

Pass a local file if you already downloaded one:
`./install.sh ~/Downloads/vlswmplayer-1.5.0-x86_64.AppImage`.
The file is copied, so the build in the source tree stays where it is.

### Update

```bash
cd vlswmplayer
./update.sh
```

It pulls the newest release from GitHub and replaces the binary, the desktop
entry and the icon. Your likes (`~/.config/vlswmplayer`), the track cache and
the ZEN lookup cache (`~/.cache/vlswmplayer`) are never touched. The old
`zen_history.json` from earlier versions is removed automatically on first
start.

### Run without installing

```bash
chmod +x vlswmplayer-1.5.0-x86_64.AppImage
./vlswmplayer-1.5.0-x86_64.AppImage
```

If FUSE is not available:

```bash
./vlswmplayer-1.5.0-x86_64.AppImage --appimage-extract-and-run
```

## Controls

| Key | Action |
| --- | --- |
| `SPACE` | play / pause |
| `←` / `→` | previous / next track |
| `SHIFT+←` / `SHIFT+→` | seek ∓5 s |
| `↑` / `↓` | volume ±5 |
| `TAB` | switch `ZEN` / `SEARCH` / `LIKES` |
| `F` | like or unlike the selected track (on ZEN — the current one) |
| `M` | open the menu (export or import likes) |
| `1` / `2` | menu items while the menu is open |
| `CTRL+SHIFT+C` | clear the track cache and the ZEN lookup cache |
| `/` | focus the search field |
| `ENTER` | play the selected track; on ZEN — start or pause the wave |
| `Q` | quit |

Rows are clickable, progress and volume bars are draggable, the mouse wheel
scrolls the list.

## Files

| Path | Contents |
| --- | --- |
| `~/.config/vlswmplayer/config` | volume, last query, UI scale |
| `~/.config/vlswmplayer/likes.json` | liked tracks |
| `~/.cache/vlswmplayer/tracks/` | cached audio, one file per track |
| `~/.cache/vlswmplayer/zen/` | cached ZEN API responses, 24 hours |
| `~/.cache/vlswmplayer/client_id` | SoundCloud client id refreshed from the website |
| `~/.local/share/vlswmplayer/zen_recent.json` | last 100 started ZEN tracks and last 10 artists |

Config example:

```ini
volume = 70
last_query =
scale = 0.85
```

## How it works

- Search: `GET https://api-v2.soundcloud.com/search/tracks` with a `client_id`
  from the player's cache. If the id goes stale, the player scrapes a fresh one
  from `soundcloud.com` and caches it; `yt-dlp scsearch10` is the last fallback.
- ZEN: I hydrate likes in batches (`/tracks?ids=`) to learn each uploader's id
  (stored in `likes.json` and in exported libraries). The ten latest likes are
  the seeds; for each seed the player requests `/tracks/{id}/related`,
  `/users/{id}/likes` and `/users/{id}/tracks`, caching every response for 24
  hours in memory and under `~/.cache/vlswmplayer/zen`. Signals are counted per
  distinct seed and source; a candidate is accepted with at least two signals
  or the same uploader/artist key as a seed. Candidates must have playable
  media, last at least 30 seconds, not be liked, not be in the last 100 started
  tracks and not repeat an artist from the last ten. The queue keeps up to 20
  tracks and refills when fewer than five remain; if candidates run out I widen
  the seeds with older likes in batches of ten, and once the 100-track window
  is exhausted the oldest 20 tracks are forgotten. `genre` and `tags` stay in
  `likes.json` and exports for compatibility, but ZEN ignores them and never
  searches by genre.
- Playback: the track's `media.transcodings` entry is resolved into a direct
  HLS URL and handed to `mpv` over its JSON IPC socket. Encrypted
  (`*-encrypted-hls`) tracks are filtered out. Before the next stream resolves
  I reset mpv's finished state so a completed track cannot skip the queue while
  it loads.
- State: mpv pushes `time-pos`, `duration`, `pause` and `idle-active` as
  property changes; the UI only reads them.
- Cache: `yt-dlp` downloads the same track into `~/.cache/vlswmplayer/tracks`
  while it plays, so the next start needs no network. `CTRL+SHIFT+C` clears
  both the track cache and the ZEN lookup cache.

## Build from source

```bash
cargo build --release
bash scripts/build-appimage.sh
```

The script downloads `yt-dlp` and `appimagetool`, packs the binary, the font,
the icon and the `.desktop` file, and writes
`vlswmplayer-<version>-x86_64.AppImage` next to the sources.

## Notes

- SoundCloud's public endpoints are not an official API. They can change, and
  the `client_id` can expire; the `yt-dlp` fallback exists for that reason.
- The player does not touch your SoundCloud account: no login, no likes
  written back to the service.
- Tracks protected by DRM are skipped.

## License

[MIT](LICENSE). The bundled JetBrains Mono font is licensed under the
[SIL Open Font License 1.1](assets/JetBrainsMono-OFL.txt).
