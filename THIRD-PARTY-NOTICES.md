# Third-party software

## FFmpeg

The Windows downloads of this app include `ffmpeg.exe` and `ffprobe.exe` from the
[FFmpeg project](https://ffmpeg.org), which the app runs as separate programs to read
photos and videos and to encode the finished video. They are unmodified builds from
[gyan.dev](https://www.gyan.dev/ffmpeg/builds/) (or, as a fallback,
[BtbN/FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds)).

FFmpeg is licensed under the GNU General Public License version 3 (GPL-3.0) in these
builds. The full licence text is included next to `ffmpeg.exe` as `FFMPEG-LICENSE.txt`.

Source code:
- FFmpeg: https://ffmpeg.org/download.html (and https://github.com/FFmpeg/FFmpeg)
- Build scripts / exact sources for the bundled build: https://www.gyan.dev/ffmpeg/builds/

**Mac version:** the Mac download includes `ffmpeg` and `ffprobe` that this project builds
itself (`.github/scripts/build-ffmpeg-macos.sh`) from:

- FFmpeg n9.0.2 — https://github.com/FFmpeg/FFmpeg, commit `946fcce07b6dcd0331c8cc609192aeff5e1924f8`
- x264 (stable) — https://code.videolan.org/videolan/x264 via its GitHub mirror, commit `31e19f92f00c7003fa115047ce50978bc98c3a0d`

configured with `--enable-gpl --enable-version3 --enable-libx264`, so the result is licensed under
the GPL-3.0 (licence text included in the app as `FFMPEG-LICENSE.txt`). The exact source code is
attached to every release that includes the Mac version (`ffmpeg-n9.0.2-source.tar.gz`,
`x264-stable-source.tar.gz`), together with the build script in this repository.

FFmpeg is a trademark of Fabrice Bellard, originator of the FFmpeg project.
This app is not affiliated with or endorsed by the FFmpeg project.

## Rust and JavaScript libraries

The app itself is built with [Tauri](https://tauri.app) (MIT / Apache-2.0),
[tiny-skia](https://github.com/RazrFalcon/tiny-skia) (BSD-3-Clause),
[image](https://github.com/image-rs/image) (MIT / Apache-2.0),
[kamadak-exif](https://github.com/kamadak/exif-rs) (BSD-2-Clause),
[rayon](https://github.com/rayon-rs/rayon), [serde](https://serde.rs),
[chrono](https://github.com/chronotope/chrono), [rfd](https://github.com/PolyMeilex/rfd)
(all MIT / Apache-2.0) and their dependencies.

## Beat detection

To find the beats in your music, the app includes the **Beat This!** model, from the
Institute of Computational Perception, JKU Linz, Austria
(https://github.com/CPJKU/beat_this), by way of the
[beat-this-rs](https://github.com/danigb/beat-this-rs) Rust port. It runs entirely on your
computer. The two model files are in the `models` folder:

- `beat_this_small.onnx`: the small Beat This! model
- `mel_spectrogram.onnx`: the audio front end that feeds it

The model and the port are under the MIT License. The authors of Beat This! note that some of
the audio used to train the model is protected by copyright; none of that audio is included.

The model is run by [rten](https://github.com/robertknight/rten) by Robert Knight
(MIT / Apache-2.0).

```
MIT License

Copyright (c) 2025 danigb (Rust port)
Copyright (c) 2024 Institute of Computational Perception, JKU Linz, Austria ("Beat This!" original work)

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
