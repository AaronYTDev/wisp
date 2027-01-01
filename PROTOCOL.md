# The Wisp graphics protocol

Wisp's image protocol is [Kitty's](https://sw.kovidgoyal.net/kitty/graphics-protocol/) plus four
extensions. Programs written for Kitty work unchanged, and programs that use the extensions can
detect them and fall back.

A command is `ESC _ G key=value,... ; base64 data ESC \`.

    printf '\e_Ga=T,f=101,t=f;%s\e\\\n' "$(printf %s "$PWD/photo.jpg" | base64 -w0)"

## Extensions

**`f=101`: any image file.** The data is a PNG, JPEG, GIF or WebP file, recognized by its content.
The image is therefore sent in its compressed form, and the program needs no decoder.
Animated GIF and WebP files start playing by themselves; control them with `a=a` as usual.
EXIF rotation of JPEG files is applied. Unreadable data gives `EBADIMAGE`.

**`o=l`: LZ4.** Like `o=z`, but much cheaper to unpack, so it suits live pixels (`f=24`, `f=32`).
The data is one LZ4 block after its unpacked size as a 32-bit little-endian number.

**`F`: fit.** How to fill the box when both `c` and `r` are given:

| Value | Meaning |
|---|---|
| `F=0` | stretch (the default, as in Kitty) |
| `F=1` | contain: the whole image, centered |
| `F=2` | cover: fill the box, cropping what sticks out |

**Decoding in the background.** With `q=2`, or without an id, nobody waits for a reply, so still
images are decoded on other threads while the terminal goes on with the text after them.

## Detecting it

Ask, then send a device attributes request, which every terminal answers:

    ESC _ G a=q,i=31,s=1,v=1,f=24;AAAA ESC \
    ESC _ G a=q,i=32,f=101;R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7 ESC \
    ESC [ c

`i=31;OK` before the device attributes means Kitty's protocol works. `i=32;OK` means the extensions
do too. Programs started in wisp also find its version in `$WISP`, but not over ssh.

## Fastest ways to send

1. A file on the same computer: `t=f` with its path.
2. Live pixels on the same computer: `t=s` with `f=32` and shared memory.
3. Over ssh: `t=d` with `f=101`, or `o=l` for live pixels.

Keep the same `i` and `p` for each frame of a video, and wrap each frame in `ESC [ ? 2026 h` and
`ESC [ ? 2026 l`, so that text and images change together.

## Supported from Kitty

All actions (`t T p q d f a c`), all transmission types (`d f t s`), chunks, zlib, cropping,
offsets, z-index, all kinds of deletion, animations, Unicode placeholders and relative placements.

Small differences:

- The cursor moves by the rows an image covers. Kitty counts more rows for some images whose width is
  not a whole number of cells.
- When an image scrolls at a bottom margin, the cursor stays inside the margins.
- An unknown action or transmission type gives `EINVAL`; Kitty says nothing.
- Relative placements may be chained at least 8 deep, as in Kitty.

## Limits

One image: 10,000 pixels per side, 100 million pixels, 256 MB. All images of one screen: `memory` in
the `[images]` section of the config, 320 MB by default; the oldest go first, starting with those not
on display. Files must be regular files, and never from `/proc`, `/sys` or `/dev` (except `/dev/shm`).
