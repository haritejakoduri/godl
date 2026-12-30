# FFmpeg for the phone apps' player (libav.js, custom build)

`../static/soft.js` uses these files to play in the phone apps what neither the phone's web view nor, on Android, the app's small ffmpeg can turn into a picture:

- AVI, WMV/ASF, FLV, MPG/VOB, MPEG-TS, Matroska and DV files
- DivX/Xvid, MPEG-1/2, WMV/VC-1, H.263/Sorenson, VP6, Motion JPEG and DV video
- their sound: MP2/MP3, AAC, Dolby, DTS, TrueHD, WMA, PCM, ADPCM, AMR and Nellymoser

They're loaded only when such a film is opened, and built only into the Android and iPhone apps: a computer converts such films with ffmpeg.

They are build 1 from desktray's video player, unchanged but for being packed with `gzip -9n`, which is also how they're served. When rebuilding, change the `1` in their address (`webui/mod.rs`, `soft.js`, `licenses.txt`): browsers keep them for a long time.

## Licence and source

FFmpeg is LGPL 2.1 or later. Its full licence, and those of the parts of it and of Emscripten that have others, are at the top of `libav-6.11.9.0.2-oldvideo.wasm.mjs`. libav.js's own glue and emfiberthreads are under the 0-clause BSD licence, which asks for no notice.

Built from unmodified sources:

- libav.js v6.11.9.0.2: https://github.com/Yahweasel/libav.js/tree/v6.11.9.0.2
- FFmpeg 9.0.2 (tag n9.0.2): https://github.com/FFmpeg/FFmpeg/tree/n9.0.2
- emfiberthreads 1.3: https://github.com/Yahweasel/emfiberthreads/tree/v1.3

The compiler is Emscripten 6.0.5.

## Rebuilding

```sh
git clone --branch v6.11.9.0.2 https://github.com/Yahweasel/libav.js && cd libav.js
# FFmpeg 9.0.2 as build/ffmpeg-9.0.2.tar.xz, and emfiberthreads 1.3 as build/emfiberthreads-1.3.tar.gz
cd configs && ./mkconfig.js oldvideo '<the list below>' && cd ..
make OPTFLAGS=-O3 dist/libav-6.11.9.0.2-oldvideo.wasm.mjs
gzip -9n dist/libav-6.11.9.0.2-oldvideo.wasm.mjs dist/libav-6.11.9.0.2-oldvideo.wasm.wasm
```

libav.js's other file, `libav-6.11.9.0.2-oldvideo.mjs`, isn't needed: soft.js speaks to the worker itself.

The configuration (`oldvideo`):

```json
["avformat", "avcodec",
 "demuxer-avi", "demuxer-asf", "demuxer-flv", "demuxer-mpegps", "demuxer-mpegts", "demuxer-mpegvideo",
 "demuxer-webm", "demuxer-mp4", "demuxer-dv",
 "parser-h264", "parser-hevc", "parser-mpeg4video", "parser-mpegvideo", "parser-h263", "parser-vc1",
 "parser-mpegaudio", "parser-ac3", "parser-aac", "parser-dca", "parser-mlp", "parser-mjpeg",
 "decoder-mpeg4", "decoder-msmpeg4v1", "decoder-msmpeg4v2", "decoder-msmpeg4v3", "decoder-mpeg1video",
 "decoder-mpeg2video", "decoder-wmv1", "decoder-wmv2", "decoder-wmv3", "decoder-vc1", "decoder-h263",
 "decoder-flv", "decoder-vp6", "decoder-vp6f", "decoder-vp6a", "decoder-mjpeg", "decoder-dvvideo",
 "decoder-mp1float", "decoder-mp2float", "decoder-mp3float", "decoder-aac", "decoder-ac3", "decoder-eac3",
 "decoder-dca", "decoder-truehd", "decoder-mlp", "decoder-wmav1", "decoder-wmav2", "decoder-wmapro",
 "decoder-vorbis", "decoder-pcm_s16le", "decoder-pcm_s16be", "decoder-pcm_u8", "decoder-pcm_s24le",
 "decoder-pcm_s32le", "decoder-pcm_f32le", "decoder-pcm_alaw", "decoder-pcm_mulaw", "decoder-pcm_dvd",
 "decoder-pcm_bluray", "decoder-adpcm_ima_wav", "decoder-adpcm_ms", "decoder-adpcm_swf", "decoder-nellymoser",
 "decoder-amrnb", "decoder-amrwb"]
```

H.264 is left out on purpose: soft.js passes it to the web view's own decoder (WebCodecs), which is faster.
