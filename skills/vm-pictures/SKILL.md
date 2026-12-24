---
name: vm-pictures
description: Read before making a chart, a diagram, a cartoon or a filmed web page into a GIF or an MP4. In a VM, code draws every frame and ffmpeg joins them, so motion is smooth, numbers are right, and 40 frames cost no more than 4.
---

# GIFs and clips made in a VM

Use this for anything code can draw: charts, words, shapes, a simple cartoon figure, a movement along a path. Axes stand still, text is sharp, and the loop has no jump. For a painted or photographic look use `image`, if you have it. To join, cut or shrink pictures from the chat use `raster`: they can't be copied into a VM.

Below, PROFILE is the VM your instructions name. If they give a `--secret DRN`, put it straight after `ssh`.

## Draw the frames as SVG: ffmpeg reads them

No browser and no screenshots. Change `svg(t)`, which returns the whole picture at moment `t`, from 0 to 1.

```sh
cat <<'JS' | ssh PROFILE -- node -
const fs = require('fs'), {execSync} = require('child_process');
const FRAMES = 40, FPS = 15;
const svg = t => `<svg xmlns="http://www.w3.org/2000/svg" width="640" height="480" font-family="sans-serif">
<rect width="640" height="480" fill="#fff"/>
<circle cx="320" cy="${400 - 300 * Math.abs(Math.sin(Math.PI * t))}" r="40" fill="crimson"/></svg>`;
process.chdir('/artifacts');
execSync('rm -f f*.svg');
for (let n = 0; n < FRAMES; n++) fs.writeFileSync(`f${String(n).padStart(3, '0')}.svg`, svg(n / FRAMES));
const make = out => execSync(`ffmpeg -y -loglevel error -framerate ${FPS} -i f%03d.svg ${out}`);
make('-filter_complex "split[a][b];[a]palettegen[p];[b][p]paletteuse" -loop 0 out.gif');
make(`-vf "select=not(mod(n\\,${Math.ceil(FRAMES / 6)})),scale=400:-1,tile=3x2" -frames:v 1 look.png`);
console.log(fs.statSync('out.gif').size);
JS
ssh --artifacts PROFILE look.png
ssh --artifacts PROFILE out.gif
```

`look.png` is six of the frames in one picture. Look at it, not at the GIF, which a model can't open. Then `asset send` the GIF.

- **A loop without a jump:** the picture at `t` = 1 has to equal the one at 0, as with `Math.sin(2 * Math.PI * t)`.
- **A chart that fills in:** be done at `t` = 0.7 and hold the full chart for the rest, two seconds or more.
- **An MP4,** for a chat that plays no GIF, or anything over ten seconds: `make('-c:v libx264 -pix_fmt yuv420p -movflags +faststart out.mp4')`. Width and height have to be even.

## A GIF of a web page or a clip

Film it with `browse record` (the `vm` skill), then make the GIF in two passes, because one runs out of memory on a clip:

```sh
ssh PROFILE -- sh -c 'cd /artifacts && ffmpeg -y -loglevel error -i clip.mp4 -vf fps=8,scale=800:-1,palettegen p.png && ffmpeg -y -loglevel error -i clip.mp4 -i p.png -lavfi "fps=8,scale=800:-1[v];[v][1:v]paletteuse" -loop 0 clip.gif && ls -l clip.gif'
ssh --artifacts PROFILE clip.gif
```

A file can be 8 MiB at most. Over that, lower `fps`, then `scale`.
