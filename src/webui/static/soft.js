// Plays in the phone apps what the phone itself can't: AVI, WMV, FLV, old
// MPEG and what's in them. FFmpeg reads and decodes it, as WebAssembly in a
// worker of its own; the pictures are drawn on a canvas, and the sound goes
// to Web Audio, whose clock the pictures follow. It's loaded only for such
// a film. The way it works comes from the player of desktray.in.
//
// One reader goes through the file in order and feeds both. The sound is
// decoded a few seconds ahead, the pictures a few frames. A seek goes to
// the keyframe before the time that's wanted and decodes from there on.
//
// Meanwhile the page's own video element answers as if it were playing
// this, so the rest of the page needs to know little about it.

const LIBAV = 'libav/1/libav-6.11.9.0.2-oldvideo.wasm.mjs';
const FILE = 'film';
const BLOCK = 1 << 20;
const BLOCKS = 10;                  // of the file, held at once
const PICTURES = 8;                 // decoded ahead
const PACKETS = 32 << 20;           // bytes read, but not yet decoded
const PIECE = 256 * 1024;           // read at a time
// The most a phone may be asked to decode by itself.
const MUCH = 2560 * 1440;

// As FFmpeg has them.
const PICTURE = 0, SOUND = 1, KEY = 1, EOF = -541478725, AGAIN = -6, SKIP_ALL = 48, NEVER = -0x80000000;
const SHAPES = {   // of a picture's colours: how much narrower and lower they are than it
  0: [1, 1], 12: [1, 1], 33: [1, 1], 4: [1, 0], 13: [1, 0], 5: [0, 0], 14: [0, 0], 6: [2, 2], 7: [2, 0], 31: [0, 1], 32: [0, 1], 8: null,
};
const FULL_RANGE = [8, 12, 13, 14, 32];
// What the browser decodes, faster than FFmpeg could here.
const BY_BROWSER = ['h264', 'hevc', 'vp8', 'vp9'];

const pause = (ms) => new Promise((done) => setTimeout(done, ms));
const long = (lo, hi) => hi * 0x100000000 + (lo >>> 0);
const halves = (n) => { const hi = Math.floor(n / 0x100000000); return [n - hi * 0x100000000, hi]; };

// An error of which the page is to know the kind: "much" for what a phone
// can't do, however good the file is, and "read" for a file out of reach.
const wrong = (name, says) => Object.assign(new Error(says), { name });

// ---------- FFmpeg ----------

// The worker is libav.js's own, which is asked by [number, name, ...arguments].
class FFmpeg {
  constructor(read) {
    this.waiting = new Map();
    this.last = 0;
    this.worker = new Worker(LIBAV, { type: 'module' });
    this.ready = new Promise((yes, no) => {
      this.waiting.set('onready', [yes, no]).set('error', [yes, no]);
      this.worker.onerror = (e) => { e.preventDefault(); this.end(new Error('FFmpeg didn’t start')); };
    });
    this.worker.onmessage = ({ data: [id, , went, answer] }) => {
      if (id === 'onblockread') { read(...answer); return; }
      const ask = this.waiting.get(id);
      if (!ask) return;
      this.waiting.delete(id);
      ask[went ? 0 : 1](answer);
    };
    this.worker.postMessage({ config: { variant: 'oldvideo' } });
  }

  ask(...what) {
    return new Promise((yes, no) => {
      if (!this.worker) { no(new Error('closed')); return; }
      this.waiting.set(++this.last, [yes, no]);
      this.worker.postMessage([this.last, ...what]);
    });
  }

  // Ending the worker frees all that FFmpeg and the file took.
  end(why = new Error('closed')) {
    if (this.worker) this.worker.terminate();
    this.worker = null;
    for (const [, no] of this.waiting.values()) no(why);
    this.waiting.clear();
  }
}

// ---------- the file ----------

// Read in pieces of a megabyte, with the next one already on its way.
class Pieces {
  constructor(url) {
    Object.assign(this, { url, size: 0, held: new Map(), before: -1, stop: new AbortController() });
  }

  async open() {
    const { signal } = this.stop;
    const r = await fetch(this.url, { headers: { Range: 'bytes=0-' + (BLOCK - 1) }, signal });
    if (!r.ok) throw new Error((await r.json().catch(() => ({}))).error || r.statusText);
    this.size = +(/\/(\d+)$/.exec(r.headers.get('content-range') || '') || [])[1] || 0;
    if (r.status !== 206 || !this.size) throw new Error('Its server doesn’t send parts of a file');
    this.held.set(0, r.arrayBuffer().then((b) => new Uint8Array(b)));
  }

  piece(n) {
    let p = this.held.get(n);
    if (p) this.held.delete(n);
    else {
      p = this.fetch(n);
      p.catch(() => { if (this.held.get(n) === p) this.held.delete(n); });
    }
    this.held.set(n, p);   // the latest last
    while (this.held.size > BLOCKS) this.held.delete(this.held.keys().next().value);
    return p;
  }

  async fetch(n) {
    const from = n * BLOCK, to = Math.min(this.size, from + BLOCK) - 1, { signal } = this.stop;
    for (let tries = 0; ; tries++) {
      try {
        const r = await fetch(this.url, { headers: { Range: 'bytes=' + from + '-' + to }, signal });
        if (r.status !== 206) throw new Error((await r.json().catch(() => ({}))).error || r.statusText || 'Its server doesn’t send parts of a file');
        const got = new Uint8Array(await r.arrayBuffer());
        if (got.length !== to - from + 1) throw new Error('It broke off');
        return got;
      } catch (err) {
        // A connection lost for a moment shouldn't end the film.
        if (signal.aborted || tries >= 4) throw err instanceof TypeError ? new Error('Can’t reach godl. Is it still running?') : err;
        await pause(500 * 2 ** tries);
      }
    }
  }

  // At least a byte from `at` on, as many as are at hand.
  async read(at) {
    if (at >= this.size) return null;
    const n = Math.floor(at / BLOCK), p = this.piece(n), on = n === this.before + 1 || n === this.before;
    for (let i = 1; on && i < 3 && (n + i) * BLOCK < this.size; i++) if (!this.held.has(n + i)) this.piece(n + i).catch(() => {});
    this.before = n;
    return (await p).slice(at - n * BLOCK);
  }

  close() { this.stop.abort(); this.held.clear(); }
}

// ---------- pictures ----------

// Draws brightness and colours as they come, which the phone's graphics turn into red, green and blue.
class Screen {
  constructor(canvas) {
    this.canvas = canvas;
    this.lost = (e) => e.preventDefault();
    this.back = () => { this.begin(); if (this.last) this.draw(this.last); };
    canvas.addEventListener('webglcontextlost', this.lost);
    canvas.addEventListener('webglcontextrestored', this.back);
    this.begin();
  }

  begin() {
    const g = this.g = this.canvas.getContext('webgl', { alpha: false, antialias: false, depth: false });
    if (!g) throw new Error('There’s no WebGL here');
    const program = g.createProgram();
    for (const [kind, code] of [[g.VERTEX_SHADER, `
      attribute vec2 at; varying vec2 p;
      void main() { p = vec2(at.x, 1.0 - at.y); gl_Position = vec4(at * 2.0 - 1.0, 0.0, 1.0); }`], [g.FRAGMENT_SHADER, `
      #ifdef GL_FRAGMENT_PRECISION_HIGH
      precision highp float;
      #else
      precision mediump float;
      #endif
      varying vec2 p; uniform sampler2D y, u, v; uniform mat3 colours; uniform vec3 zero;
      void main() { gl_FragColor = vec4(colours * (vec3(texture2D(y, p).r, texture2D(u, p).r, texture2D(v, p).r) - zero), 1.0); }`]]) {
      const s = g.createShader(kind);
      g.shaderSource(s, code);
      g.compileShader(s);
      g.attachShader(program, s);
    }
    g.linkProgram(program);
    g.useProgram(program);
    g.bindBuffer(g.ARRAY_BUFFER, g.createBuffer());
    g.bufferData(g.ARRAY_BUFFER, new Float32Array([0, 0, 1, 0, 0, 1, 1, 1]), g.STATIC_DRAW);
    const at = g.getAttribLocation(program, 'at');
    g.enableVertexAttribArray(at);
    g.vertexAttribPointer(at, 2, g.FLOAT, false, 0, 0);
    g.pixelStorei(g.UNPACK_ALIGNMENT, 1);
    this.where = (name) => g.getUniformLocation(program, name);
    ['y', 'u', 'v'].forEach((name, i) => {
      g.uniform1i(this.where(name), i);
      g.activeTexture(g.TEXTURE0 + i);
      g.bindTexture(g.TEXTURE_2D, g.createTexture());
      for (const k of [g.TEXTURE_WRAP_S, g.TEXTURE_WRAP_T]) g.texParameteri(g.TEXTURE_2D, k, g.CLAMP_TO_EDGE);
      for (const k of [g.TEXTURE_MIN_FILTER, g.TEXTURE_MAG_FILTER]) g.texParameteri(g.TEXTURE_2D, k, g.LINEAR);
    });
    this.look = '';
  }

  draw(p) {
    const { g, canvas } = this, { width: w, height: h, wide, data, format } = p;
    this.last = p;
    if (g.isContextLost()) return;
    // What's on a DVD is stretched to its real width.
    if (canvas.width !== wide || canvas.height !== h) Object.assign(canvas, { width: wide, height: h });
    g.viewport(0, 0, wide, h);
    const full = FULL_RANGE.includes(format), look = full + ' ' + (h > 576);
    if (look !== this.look) {
      this.look = look;
      // Up to a DVD's size, colours are as television had them; after that as HD has.
      const [r, b] = h > 576 ? [0.2126, 0.0722] : [0.299, 0.114], a = full ? 1 : 255 / 219, c = full ? 1 : 255 / 224, green = 1 - r - b;
      g.uniformMatrix3fv(this.where('colours'), false, [a, a, a, 0, (-c * 2 * b * (1 - b)) / green, c * 2 * (1 - b), c * 2 * (1 - r), (-c * 2 * r * (1 - r)) / green, 0]);
      g.uniform3f(this.where('zero'), full ? 0 : 16 / 255, 128 / 255, 128 / 255);
    }
    const shape = SHAPES[format];
    let from = 0;
    for (let i = 0; i < 3; i++) {
      const [pw, ph] = !i ? [w, h] : shape ? [(w + (1 << shape[0]) - 1) >> shape[0], (h + (1 << shape[1]) - 1) >> shape[1]] : [1, 1];
      const plane = i && !shape ? new Uint8Array([128]) : data.subarray(from, from + pw * ph);
      from += pw * ph;
      g.activeTexture(g.TEXTURE0 + i);
      g.texImage2D(g.TEXTURE_2D, 0, g.LUMINANCE, pw, ph, 0, g.LUMINANCE, g.UNSIGNED_BYTE, plane);
    }
    g.drawArrays(g.TRIANGLE_STRIP, 0, 4);
  }

  // A page may have only so many of these.
  end() {
    this.canvas.removeEventListener('webglcontextlost', this.lost);
    this.canvas.removeEventListener('webglcontextrestored', this.back);
    const e = this.g && this.g.getExtension('WEBGL_lose_context');
    if (e) e.loseContext();
    this.last = null;
  }
}

// What the browser wants to be told of a picture it's to decode: its kind
// in the way of RFC 6381, from what the file says about it.
const hex = (b) => b.toString(16).padStart(2, '0');
function codecName(name, x, profile) {
  if (name === 'vp8') return 'vp8';
  if (name === 'vp9') return profile === 2 ? 'vp09.02.40.10' : 'vp09.00.40.08';
  if (name === 'hevc') {
    if (!x || x.length < 23 || x[0] !== 1) return 'hvc1.1.6.L120.B0';
    let fits = 0;
    for (let i = 0; i < 32; i++) if (x[2 + (i >> 3)] & (0x80 >> (i & 7))) fits += 2 ** i;
    const more = [...x.slice(6, 12)];
    while (more.length && !more[more.length - 1]) more.pop();
    return ['hvc1', ['', 'A', 'B', 'C'][x[1] >> 6] + (x[1] & 31), fits.toString(16), (x[1] & 32 ? 'H' : 'L') + x[12], ...more.map((b) => b.toString(16))].join('.');
  }
  if (x && x[0] === 1) return 'avc1.' + hex(x[1]) + hex(x[2]) + hex(x[3]);
  for (let i = 0; x && i + 6 < x.length; i++) {
    if (!x[i] && !x[i + 1] && x[i + 2] === 1 && (x[i + 3] & 31) === 7) return 'avc1.' + hex(x[i + 4]) + hex(x[i + 5]) + hex(x[i + 6]);
  }
  return 'avc1.640028';
}

// ---------- sound ----------

// Samples as numbers from -1 to 1. A phone has two speakers at most, so more channels than that are mixed.
const FRONT_L = 1, FRONT_R = 2, CENTRE = 4, DEEP = 8, LEFT = 0x10 | 0x40 | 0x200, RIGHT = 0x20 | 0x80 | 0x400, BEHIND = 0x100;
const USUAL = { 1: 4, 2: 3, 3: 7, 4: 0x33, 5: 0x37, 6: 0x3f, 7: 0x13f, 8: 0x63f };
function samples(f) {
  const { nb_samples: n, channels: ch, data } = f, apart = Array.isArray(data);
  const kind = f.format > 4 ? f.format - 5 : f.format, [by, less] = [[128, 1], [32768, 0], [2147483648, 0], [1, 0], [1, 0]][kind] || [];
  if (!n || !ch || !by) return null;
  const one = (c) => {
    const from = apart ? data[c] : data, step = apart ? 1 : ch, out = new Float32Array(n);
    for (let i = 0, j = apart ? 0 : c; i < n; i++, j += step) out[i] = from[j] / by - less;
    return out;
  };
  if (ch <= 2) return ch === 1 ? [one(0)] : [one(0), one(1)];
  const l = new Float32Array(n), r = new Float32Array(n), mask = f.channel_layout || USUAL[ch] || 0;
  for (let c = 0, bit = 1; c < ch; c++, bit *= 2) {
    while (mask && bit < 0x40000 && !(mask & bit)) bit *= 2;
    const h = Math.SQRT1_2, [gl, gr] = bit === FRONT_L ? [1, 0] : bit === FRONT_R ? [0, 1] : bit === CENTRE || bit === BEHIND ? [h, h]
      : bit & LEFT ? [h, 0] : bit & RIGHT ? [0, h] : bit === DEEP ? [0, 0] : [h / 2, h / 2];
    if (!gl && !gr) continue;
    const p = one(c);
    for (let i = 0; i < n; i++) { l[i] += gl * p[i]; r[i] += gr * p[i]; }
  }
  // Added up like that, a film can get louder than there's room for.
  for (const p of [l, r]) for (let i = 0; i < n; i++) p[i] = Math.max(-1, Math.min(1, p[i] * 0.75));
  return [l, r];
}

// The same sound in less time or more, as high as it was: pieces of it are
// laid over each other, each from about where it's due and there from where
// it goes on most like the one before. It begins and ends with just the
// samples that `b` does, so what follows joins without a click.
export function stretch(b, by) {
  const n = b.length, long = Math.max(1, Math.round(n / by)), all = [...Array(b.numberOfChannels).keys()].map((c) => b.getChannelData(c));
  const times = Math.max(1, Math.round(long / (b.sampleRate * 0.02)) - 1), hop = Math.floor(long / (times + 1)), reach = Math.round(b.sampleRate * 0.01);
  const out = all.map(() => new Float32Array(long)), [lead] = all;
  if (!hop || n <= hop) return new AudioBuffer({ length: long, numberOfChannels: all.length, sampleRate: b.sampleRate });
  const put = (at, from, size, before) => all.forEach((a, c) => {
    for (let i = 0; i < size; i++) {
      const part = before === undefined || i >= hop ? 1 : (i + 0.5) / hop, was = before === undefined ? 0 : a[before + i] || 0;
      out[c][at + i] = (a[from + i] || 0) * part + was * (1 - part);
    }
  });
  let was = 0;
  put(0, 0, hop);
  for (let k = 1; k <= times; k++) {
    const goes = was + hop;
    if (k === times) { const size = long - k * hop; put(k * hop, Math.max(0, n - size), size, goes); break; }
    const due = Math.round(k * hop * by), from = Math.max(0, due - reach), to = Math.min(n - hop, due + reach);
    let best = Math.max(0, Math.min(due, n - hop)), most = -Infinity;
    for (let at = from; at <= to; at += 2) {
      let like = 0, loud = 1e-6;
      for (let i = 0; i < hop; i += 4) { const v = lead[at + i]; like += v * (lead[goes + i] || 0); loud += v * v; }
      like /= Math.sqrt(loud);
      if (like > most) { most = like; best = at; }
    }
    put(k * hop, best, hop, goes);
    was = best;
  }
  const to = new AudioBuffer({ length: long, numberOfChannels: all.length, sampleRate: b.sampleRate });
  out.forEach((a, c) => to.copyToChannel(a, c));
  return to;
}

// ---------- the player ----------

class Soft {
  // Hears of what happens by the names a video element has for it, and of
  // "slow" once decoding can't keep up for good.
  constructor(url, canvas, isFilm, hear) {
    Object.assign(this, {
      canvas, isFilm, hear, opened: false, file: new Pieces(url), dead: false, error: '',
      width: 0, height: 0, length: 0, tracks: [], track: -1,
      v: null, a: null, streams: [], sounds: [], start: 0, ctx: null, gain: null,
      playing: false, stalled: false, ended: false, at: 0, since: 0, from: 0, volume: 1,
      round: 0, back: 0, going: Promise.resolve(), told: 0,
      dropping: false, cost: 0, behind: 0, jumped: false, waited: false, slow: false, checked: 0,
      away: 0, rate: 1,
    });
    this.clear(0);
    this.ff = new FFmpeg(async (name, at) => {
      // An error is told by not reading on: FFmpeg would take it for the end.
      try {
        const bytes = await this.file.read(at);
        this.ff.ask('ff_block_reader_dev_send', name, at, bytes).catch(() => {});
      } catch (err) { this.fail(wrong('read', err.message)); }
    });
    // Out of sight there are no frames, and the sound still has to come.
    this.beat = setInterval(() => { if (document.hidden) this.tick(); }, 250);
    const frame = () => { if (this.dead) return; this.tick(); requestAnimationFrame(frame); };
    requestAnimationFrame(frame);
    this.seen = () => this.sight();
    document.addEventListener('visibilitychange', this.seen);
  }

  // Gets it ready at `at` seconds, with the sound numbered `track` or the first there is.
  async open(at, track) {
    const { ff, file } = this;
    await file.open().catch((err) => { throw wrong('read', err.message); });
    await Promise.race([ff.ready, pause(30000).then(() => { throw new Error('FFmpeg didn’t start'); })]);
    await ff.ask('av_log_set_level', 8);
    await ff.ask('mkblockreaderdev', FILE, file.size);
    const [fmt, streams] = await ff.ask('ff_init_demuxer_file', FILE);
    Object.assign(this, { fmt, streams, packet: await ff.ask('av_packet_alloc') });
    const time = async (what) => {
      const hi = await ff.ask(what + 'hi', fmt);
      return hi === NEVER ? 0 : long(await ff.ask(what, fmt), hi) / 1e6;
    };
    this.start = await time('AVFormatContext_start_time');
    this.length = Math.max(0, await time('AVFormatContext_duration'));

    const named = async (s) => Object.assign(s, { name: await ff.ask('avcodec_get_name', s.codec_id), says: await ff.ask('ff_copyout_codecpar', s.codecpar), tb: [s.time_base_num, s.time_base_den] });
    const films = await Promise.all(streams.filter((s) => s.codec_type === PICTURE).map(named));
    this.sounds = await Promise.all(streams.filter((s) => s.codec_type === SOUND).map(named));
    // The cover of an album is a picture too.
    const film = films.find((s) => !/^(png|mjpeg|bmp|gif)$/.test(s.name)) || (this.isFilm && films[0]);
    if (film) await this.openPicture(film);
    this.tracks = this.sounds.map((s, index) => {
      const m = s.metadata || {};
      return { index, language: m.language || '', title: m.title || '', codec: s.name, channels: s.says.channels || 0 };
    });
    for (const n of [track, ...this.sounds.keys()]) if (!this.a && this.sounds[n]) await this.openSound(n).catch(() => {});
    if (!this.v && !this.a) throw new Error('There’s nothing in it that can be decoded');
    await this.only();

    const first = new Promise((done) => (this.first = done));
    this.seek(at, true);
    if (!await Promise.race([first, pause(30000)])) throw new Error(this.error || 'It couldn’t be decoded');
    this.opened = true;
  }

  async openPicture(s) {
    const { width = 0, height = 0, extradata, profile, framerate_num: num, framerate_den: den } = s.says, much = width * height > MUCH;
    this.v = { index: s.index, name: s.name, tb: s.tb, waits: true, due: [], step: num && den ? den / num : 0.04 };
    Object.assign(this, { width, height });
    if (!BY_BROWSER.includes(s.name)) {
      if (much) throw wrong('much', width + '×' + height);
      const [, c, packet, frame] = await this.ff.ask('ff_init_decoder', s.codec_id, { codecpar: s.codecpar, time_base: s.tb });
      Object.assign(this.v, { c, packet, frame });
      this.screen = new Screen(this.canvas);
      return;
    }
    if (typeof VideoDecoder === 'undefined') throw new Error('The browser decodes nothing for others');
    const inside = extradata && extradata[0] === 1 && s.name !== 'vp9';   // or else it's among the pictures
    const how = { codec: codecName(s.name, extradata, profile) };
    if (inside) how.description = extradata;
    if (width) Object.assign(how, { codedWidth: width, codedHeight: height });
    // Without a chip for these, a phone can't keep up.
    if (much || s.name === 'hevc') how.hardwareAcceleration = 'prefer-hardware';
    const can = await VideoDecoder.isConfigSupported(how).catch(() => ({}));
    if (!can.supported) throw s.name === 'hevc' || much ? wrong('much', s.name === 'hevc' ? 'HEVC' : width + '×' + height) : new Error('The browser doesn’t know ' + s.name);
    this.v.how = how;
    this.g = this.canvas.getContext('2d');
  }

  async openSound(n) {
    const s = this.sounds[n];
    const [, c, packet, frame] = await this.ff.ask('ff_init_decoder', s.codec_id, { codecpar: s.codecpar, time_base: s.tb });
    this.a = { index: s.index, tb: s.tb, c, packet, frame };
    this.track = n;
    if (this.ctx) return;
    // Or an iPhone on silent would keep it to itself.
    if (navigator.audioSession) navigator.audioSession.type = 'playback';
    const rate = s.says.sample_rate;
    // At the file's own rate, pieces of it join without a click.
    try { this.ctx = new AudioContext({ sampleRate: rate, latencyHint: 'playback' }); } catch { this.ctx = new AudioContext(); }
    this.gain = this.ctx.createGain();
    this.gain.connect(this.ctx.destination);
    this.gain.gain.value = this.volume;
    // The phone rings, say, or an iPhone doesn't let it go on out of sight.
    this.ctx.onstatechange = () => { if (this.playing && this.ctx.state !== 'running') this.pause(); };
  }

  // What isn't played isn't read either.
  async only() {
    for (const s of this.streams) await this.ff.ask('AVStream_discard_s', s.ptr, (this.v && s.index === this.v.index) || (this.a && s.index === this.a.index) ? 0 : SKIP_ALL);
  }

  fail(err) {
    if (this.dead || this.error) return;
    this.error = err.message;
    this.round++;
    this.pause();
    if (this.opened) this.hear('error'); else this.ff.end(err);
    if (this.first) this.first(false);
  }

  // ---------- reading and decoding ----------

  clear(at) {
    this.hush();
    for (const p of this.pictures || []) if (p.close) p.close();
    Object.assign(this, { pictures: [], pieces: [], packets: [], weight: 0, read: -1, at, target: at, pictured: -1, sounded: at, over: false, flushed: false, shown: false });
  }

  seconds(lo, hi, [num, den]) { return lo === undefined || hi === undefined || hi === NEVER ? null : (long(lo, hi) * num) / den - this.start; }
  when(p) { const t = this.seconds(p.pts, p.ptshi, this.v.tb); return t === null ? this.seconds(p.dts, p.dtshi, this.v.tb) : t; }

  async pump(round) {
    const { ff } = this, on = () => round === this.round && !this.dead;
    while (on()) {
      const hidden = document.hidden && this.playing, fast = Math.max(1, this.rate), ahead = (this.sounded - this.now()) / fast;
      const room = !!this.v && !hidden && this.pictures.length < (this.width * this.height > 1e6 ? 5 : PICTURES) && !(this.v.web && this.v.web.decodeQueueSize > 6);
      // The sound comes first: it breaking off is worse than a picture missing.
      const urgent = !!this.a && !this.quiet() && ahead < (hidden ? 6 : 0.8);
      if (hidden && this.packets.length) this.skip(this.packets.length);
      if (room && this.packets.length && !urgent) { await this.picture(round); continue; }
      if (this.over) {
        if (!this.flushed) await this.flush(round);
        if (!on() || this.flushed) return;
        continue;
      }
      if (!urgent && !(room && !this.packets.length) && !(this.a && ahead < 2.5 && this.weight < PACKETS)) { await pause(this.playing ? 20 : 100); continue; }
      const asked = performance.now();
      const [how, got] = await ff.ask('ff_read_frame_multi', this.fmt, this.packet, { limit: PIECE });
      if (!on()) return;
      if (performance.now() - asked > 250) this.waited = true;
      if (this.v && got[this.v.index]) this.hold(got[this.v.index]);
      if (this.a && got[this.a.index]) await this.sound(got[this.a.index], round, false);
      if (how === EOF) this.over = true;
      // A damaged file ends where it can't be read on.
      else if (how < 0 && how !== AGAIN) this.over = true;
      const end = Math.max(this.pictured, this.sounded);
      if (this.length && end > this.length + 0.5) { this.length = end; this.hear('durationchange'); }
    }
  }

  // Pictures wait here to be decoded. Where a file has them far from their sound there may be too many.
  hold(packets) {
    for (const p of packets) {
      this.packets.push(p);
      this.weight += p.data.length;
      this.read = Math.max(this.read, this.when(p) || 0);
    }
    if (this.weight > 2 * PACKETS) {
      const key = this.packets.findIndex((p, i) => i && p.flags & KEY);
      this.skip(key > 0 ? key : this.packets.length);
    }
  }
  skip(n) {
    for (const p of this.packets.splice(0, n)) this.weight -= p.data.length;
    this.v.waits = true;
  }

  // Whether there's no sound to wait for: it may be shorter than the film, or begin later.
  quiet() { return !this.a || this.over || this.read > this.sounded + 4; }

  async sound(packets, round, fin) {
    const { a } = this;
    const frames = await this.ff.ask('ff_decode_multi', a.c, a.packet, a.frame, packets, { fin, ignoreErrors: true });
    if (round !== this.round) return;
    let run = [], begins = 0, rate = 0, n = 0;
    const done = () => {
      if (!run.length) return;
      const buffer = new AudioBuffer({ length: n, numberOfChannels: run[0].length, sampleRate: rate });
      let to = 0;
      for (const f of run) { f.forEach((c, i) => buffer.copyToChannel(c, i, to)); to += f[0].length; }
      if (begins + buffer.duration > this.target) this.pieces.push({ t: begins, end: begins + buffer.duration, buffer });
      run = [];
      n = 0;
    };
    // A frame is a few hundredths of a second. Joined, there's less to do.
    for (const f of frames) {
      const s = samples(f);
      if (!s) continue;
      let t = this.seconds(f.pts, f.ptshi, f.time_base_num ? [f.time_base_num, f.time_base_den] : a.tb);
      if (t === null || Math.abs(t - this.sounded) < 0.04) t = this.sounded;
      else done();
      if (run.length && (run[0].length !== s.length || rate !== f.sample_rate || n > rate / 2)) done();
      if (!run.length) begins = t;
      rate = f.sample_rate;
      run.push(s);
      n += s[0].length;
      this.sounded = t + s[0].length / rate;
    }
    done();
    if (!this.v && this.pieces.length && this.first) this.first(true);
  }

  // A second behind, it goes on from the last keyframe that's due. The picture then catches up with the sound.
  async catchUp() {
    const t = this.now(), first = this.packets.length > 1 && this.playing && !this.stalled ? this.when(this.packets[0]) : null;
    if (first === null || first > t - 1) return;
    let to = 0;
    for (let i = 1; i < this.packets.length; i++) {
      const p = this.packets[i], at = p.flags & KEY ? this.when(p) : null;
      if (at !== null && at <= t + 0.5) to = i;
    }
    if (!to) return;
    this.skip(to);
    this.jumped = true;
    await this.fresh();
  }
  async fresh() {
    const { v } = this;
    if (!v) return;
    if (v.c) await this.ff.ask('avcodec_flush_buffers', v.c);
    if (v.web && v.web.state === 'configured') v.web.reset();
    Object.assign(v, { waits: true, due: [] });
  }

  async picture(round) {
    const { v } = this;
    await this.catchUp();
    if (round !== this.round || !this.packets.length) return;
    // After a jump it takes a keyframe to begin with. A file that marks none begins anywhere.
    if (v.waits) {
      const key = this.packets.findIndex((p) => p.flags & KEY);
      if (key > 0 || (key < 0 && v.how)) this.skip(key < 0 ? this.packets.length : key);
      if (!this.packets.length) return;
      v.waits = false;
      // MPEG has no list of its keyframes, so the one before may take a few steps back.
      if (this.back < 8 && this.when(this.packets[0]) > this.target + 0.1 && this.pictured < 0 && this.target > this.back) { this.seek(this.target, false, this.back * 2 + 1); return; }
    }
    if (v.how) { this.byBrowser(round); await pause(4); return; }
    const some = this.packets.splice(0, this.cost > 30 ? 1 : 3);
    for (const p of some) this.weight -= p.data.length;
    const began = performance.now();
    const frames = await this.ff.ask('ff_decode_multi', v.c, v.packet, v.frame, some, { ignoreErrors: true, copyoutFrame: 'video_packed' });
    this.cost += ((performance.now() - began) / some.length - this.cost) / 8;
    if (round === this.round) this.take(frames);
  }

  take(frames) {
    for (const f of frames) {
      if (!(f.format in SHAPES)) throw new Error('Its colours can’t be shown here');
      const tb = f.time_base_num ? [f.time_base_num, f.time_base_den] : this.v.tb;
      let t = this.seconds(f.best_effort_timestamp, f.best_effort_timestamphi, tb);
      if (t === null) t = this.seconds(f.pts, f.ptshi, tb);
      if (t === null) t = this.pictured < 0 ? this.target : this.pictured + this.v.step;
      const [n, d] = f.sample_aspect_ratio;
      this.add({ t, width: f.width, height: f.height, wide: n > 0 && d > 0 ? Math.round((f.width * n) / d) : f.width, data: f.data, format: f.format });
    }
  }

  add(p) {
    this.pictured = Math.max(this.pictured, p.t);
    if (p.t < this.target - 0.02) { if (p.close) p.close(); return; }
    // The browser may give them out of order.
    let i = this.pictures.length;
    while (i > 0 && this.pictures[i - 1].t > p.t) i--;
    this.pictures.splice(i, 0, p);
    if (this.first) this.first(true);
  }

  byBrowser(round) {
    const { v } = this;
    if (!v.web || v.web.state === 'closed') {
      v.web = new VideoDecoder({
        output: (f) => {
          if (this.dead || v.round !== this.round) { f.close(); return; }
          // An AVI only says in what order they're decoded, and they come in the one they're shown in.
          const t = v.due.length ? v.due.shift() : f.timestamp / 1e6;
          this.add({ t, width: f.displayWidth, height: f.displayHeight, wide: f.displayWidth, frame: f, close: () => f.close() });
        },
        error: (err) => { if (v.round === this.round) this.fail(new Error('It couldn’t be decoded: ' + err.message)); },
      });
    }
    v.round = round;
    if (v.web.state === 'unconfigured') {
      if (!v.how.description) v.how.codec = codecName(v.name, this.packets[0].data);
      v.web.configure(v.how);
    }
    while (this.packets.length && v.web.decodeQueueSize < 8) {
      const p = this.packets.shift();
      this.weight -= p.data.length;
      if (v.due.length || p.ptshi === NEVER || p.ptshi === undefined) {
        v.due.push(this.when(p) || 0);
        v.due.sort((a, b) => a - b);
      }
      v.web.decode(new EncodedVideoChunk({ type: p.flags & KEY ? 'key' : 'delta', timestamp: Math.round((this.when(p) || 0) * 1e6), data: p.data }));
    }
  }

  // What the decoders still have at the end of the file.
  async flush(round) {
    if (this.packets.length) { await pause(20); return; }
    this.flushed = true;
    const { v, a } = this;
    if (v && v.web && v.web.state === 'configured') await v.web.flush().catch(() => {});
    else if (v && v.c) {
      const frames = await this.ff.ask('ff_decode_multi', v.c, v.packet, v.frame, [], { fin: true, ignoreErrors: true, copyoutFrame: 'video_packed' });
      if (round === this.round) this.take(frames);
    }
    if (a && round === this.round) await this.sound([], round, true);
    if (round !== this.round) return;
    const end = Math.max(this.pictured, this.sounded);
    // Some files don't say how long they are, or say it wrong.
    if (this.pictured >= 0 || this.pieces.length) if (!this.length || this.length < end) { this.length = end; this.hear('durationchange'); }
    // Not even a picture where it was to begin: the last one has to do.
    if (this.first) this.first(this.pictures.length > 0 || this.pieces.length > 0);
  }

  // ---------- the clock ----------

  clock() { return this.a ? this.ctx.currentTime : performance.now() / 1000; }
  ran() { return this.playing && !this.stalled ? Math.max(this.at, this.from + (this.clock() - this.since) * this.rate) : this.at; }
  now() { return this.length ? Math.min(this.length, this.ran()) : this.ran(); }
  // How long the sound takes to be heard, over Bluetooth say. The pictures wait for it.
  late() { return this.a ? Math.min(0.5, this.ctx.outputLatency || this.ctx.baseLatency || 0) * this.rate : 0; }

  hush() {
    for (const s of this.pieces || []) {
      if (!s.node) continue;
      try { s.node.stop(); } catch { /* it hasn't begun */ }
      s.node.disconnect();
      s.node = null;
    }
  }

  // Hands over the sound that's due soon.
  hand(t) {
    while (this.pieces.length && this.pieces[0].end < t - 0.5) { const { node } = this.pieces.shift(); if (node) node.disconnect(); }
    for (const s of this.pieces) {
      if (s.t > t + (document.hidden ? 5 : 1) * Math.max(1, this.rate)) break;
      if (s.node || s.end <= t) continue;
      s.node = this.ctx.createBufferSource();
      s.node.buffer = this.rate === 1 ? s.buffer : stretch(s.buffer, this.rate);
      s.node.connect(this.gain);
      const at = this.since + (s.t - this.from) / this.rate, now = this.ctx.currentTime;
      if (at >= now) s.node.start(at); else s.node.start(now, now - at);
    }
  }

  tick() {
    if (this.dead || this.error) return;
    const finished = this.over && this.flushed;
    if (this.playing && this.stalled) {
      const sound = this.quiet() || this.pieces.some((s) => s.end > this.at + 0.3), film = !this.v || document.hidden || this.pictures.length > 0;
      if ((sound && film) || finished) {
        const since = this.clock() + 0.05, rate = this.a ? this.ctx.sampleRate : 0;
        Object.assign(this, { stalled: false, from: this.at, since: rate ? Math.round(since * rate) / rate : since });
        this.hear('playing');
      }
    } else if (this.playing) {
      const t = this.now();
      // Without sound there's nothing to break off, so slow decoding doesn't stop it.
      const dry = !this.quiet() ? !this.pieces.some((s) => s.end > t + 0.03) : !!this.v && !this.over && !this.pictures.length && !this.packets.length && t > this.pictured + 0.5;
      if (dry && !finished) {
        if (this.packets.length) this.jumped = true;
        Object.assign(this, { at: t, stalled: true });
        this.hush();
        this.hear('waiting');
      } else if (this.a) this.hand(t);
    }
    const t = this.now(), ran = this.ran(), due = ran - (this.playing && !this.stalled ? this.late() : 0);
    let p = null;
    while (this.pictures.length && this.pictures[0].t <= due + 0.008) {
      if (p && p.close) p.close();
      p = this.pictures.shift();
    }
    // Paused after a seek, the first one from there on.
    if (!p && !this.shown && this.pictures.length && (!this.playing || this.stalled)) p = this.pictures.shift();
    if (p) this.draw(p);
    if (this.playing && !this.stalled) {
      if (finished && !this.pictures.length && ran >= Math.min(this.length || Infinity, Math.max(this.a ? this.sounded - 0.02 : 0, this.v && !document.hidden ? this.pictured : 0))) {
        Object.assign(this, { at: this.length || t, playing: false, ended: true });
        this.hush();
        this.hear('pause');
        this.hear('ended');
        return;
      }
      this.keepsUp(t);
    }
    if (Math.abs(t - this.told) >= 0.2) { this.told = t; this.hear('timeupdate'); }
  }

  draw(p) {
    if (p.wide !== this.width || p.height !== this.height) Object.assign(this, { width: p.wide, height: p.height, turned: true });
    if (p.frame) {
      if (this.canvas.width !== p.width || this.canvas.height !== p.height) Object.assign(this.canvas, { width: p.width, height: p.height });
      this.g.drawImage(p.frame, 0, 0, p.width, p.height);
      p.close();
    } else this.screen.draw(p);
    if (this.turned || !this.fits) {
      this.turned = false;
      this.fits = true;
      this.hear('resize');
    }
    if (!this.shown) { this.shown = true; this.hear('seeked'); }
  }

  // Asks every second whether the pictures come in time. If not, FFmpeg
  // first leaves out those no other needs; if that's not enough for some
  // seconds, the page is told.
  keepsUp(t) {
    if (!this.v || document.hidden || performance.now() - this.checked < 1000) return;
    // Nor is a slow server the phone's fault.
    const late = !this.waited && (this.jumped || (this.packets.length > 0 && !this.pictures.length && t - this.pictured > 0.3));
    Object.assign(this, { checked: performance.now(), jumped: false, waited: false, behind: late ? this.behind + 1 : Math.max(0, this.behind - 1) });
    if (late && !this.dropping && this.v.c) {
      this.dropping = true;
      this.ff.ask('av_opt_set', this.v.c, 'skip_frame', 'noref', 0).catch(() => {});
    }
    // Faster than it was made, pictures may well be left out.
    if (this.behind >= 5 && !this.slow && this.rate <= 1) { this.slow = true; this.hear('slow'); }
  }

  // Out of sight only the sound goes on, and the pictures are taken up again after.
  sight() {
    if (document.hidden) { this.away = this.now(); return; }
    if (this.v && this.playing && this.now() - this.away > 0.5) this.seek(this.now());
    this.checked = performance.now();
    this.behind = 0;
  }

  // ---------- what the page asks for ----------

  async play() {
    if (this.playing || this.dead || this.error) return;
    if (this.ctx && this.ctx.state !== 'running') {
      // Without a tap a browser may not let it be heard.
      await Promise.race([this.ctx.resume().catch(() => {}), pause(1000)]);
      if (this.dead) return;
      if (this.ctx.state !== 'running') throw new DOMException('It takes a tap', 'NotAllowedError');
      if (this.playing) return;
    }
    if (this.ended) this.seek(0);
    Object.assign(this, { playing: true, stalled: true, checked: performance.now() + 1000 });
    this.hear('play');
  }

  pause() {
    if (!this.playing) return;
    Object.assign(this, { at: this.now(), playing: false, stalled: false });
    this.hush();
    this.hear('pause');
  }

  seek(t, first, back = 0) {
    if (this.dead || this.error) return;
    t = Math.max(0, this.length ? Math.min(this.length, t) : t);
    const round = ++this.round, before = this.going;
    this.clear(t);
    Object.assign(this, { ended: false, stalled: this.playing, told: t, back });
    if (!first && !back) { this.hear('seeking'); this.hear('timeupdate'); }
    this.going = (async () => {
      await before;
      if (round !== this.round || this.dead) return;
      const { ff, v, a } = this;
      if (!first || t > 0 || back) {
        const at = halves(Math.round((Math.max(0, t - back) + this.start) * 1e6));
        if (await ff.ask('avformat_seek_file_max', this.fmt, -1, ...at, 0) < 0) await ff.ask('av_seek_frame', this.fmt, -1, ...at, 1);
        await this.fresh();
        if (v && v.c && this.dropping) await ff.ask('av_opt_set', v.c, 'skip_frame', 'default', 0);
        this.dropping = false;
        if (a) await ff.ask('avcodec_flush_buffers', a.c);
      }
      await this.pump(round);
    })().catch((err) => { if (round === this.round) this.fail(err); });
  }

  // Another language. It goes on from where it was.
  async listen(n) {
    if (n === this.track || !this.sounds[n]) return;
    const goes = this.playing, at = this.now(), old = this.a, was = this.track;
    this.pause();
    this.round++;
    await this.going;
    if (this.dead) return;
    try { await this.openSound(n); } catch { this.hear('unheard'); }
    if (this.track !== was) {
      await this.ff.ask('ff_free_decoder', old.c, old.packet, old.frame);
      await this.only();
    }
    this.seek(at);
    if (goes) await this.play();
  }

  speed(v) {
    if (v === this.rate || !(v > 0)) return;
    const at = this.now();
    this.hush();
    Object.assign(this, { at, from: at, since: this.clock(), rate: v, behind: 0 });
    this.hear('ratechange');
  }

  loud(v) { this.volume = v; if (this.gain) this.gain.gain.value = v; }

  close() {
    if (this.dead) return;
    this.dead = true;
    this.round++;
    clearInterval(this.beat);
    document.removeEventListener('visibilitychange', this.seen);
    this.clear(0);
    if (this.v && this.v.web && this.v.web.state !== 'closed') this.v.web.close();
    if (this.ctx) { this.ctx.onstatechange = null; this.ctx.close().catch(() => {}); }
    if (navigator.audioSession) navigator.audioSession.type = 'auto';
    if (this.screen) this.screen.end();
    this.file.close();
    this.ff.end();
  }
}

// ---------- in the page ----------

// Has the page's video element answer for it, until it's closed.
export function playSoftly(url, video, isFilm) {
  const canvas = el('canvas', { 'aria-hidden': 'true' }), tell = (what) => video.dispatchEvent(new Event(what));
  let worn = false;
  const soft = new Soft(url, canvas, isFilm, (what) => { if (worn) tell(what === 'error' ? 'softerror' : what); });
  const answers = {
    paused: { get: () => !soft.playing }, ended: { get: () => soft.ended }, seeking: { get: () => !!soft.v && !soft.shown },
    currentTime: { get: () => soft.now(), set: (t) => soft.seek(t) }, duration: { get: () => soft.length || NaN },
    videoWidth: { get: () => (soft.v ? soft.width : 0) }, videoHeight: { get: () => (soft.v ? soft.height : 0) },
    buffered: { get: () => ({ length: 1, start: () => 0, end: () => Math.max(soft.now(), soft.v ? soft.pictured : soft.sounded) }) },
    playbackRate: { get: () => soft.rate, set: (v) => soft.speed(v) },
    play: { value: () => soft.play() }, pause: { value: () => soft.pause() },
  };
  const loud = () => soft.loud(video.muted ? 0 : video.volume);
  return {
    soft,
    // Takes the place of whatever the element had.
    wear() {
      video.removeAttribute('src');
      video.load();
      worn = true;
      for (const [k, how] of Object.entries(answers)) Object.defineProperty(video, k, Object.assign({ configurable: true }, how));
      video.addEventListener('volumechange', loud);
      loud();
      video.after(canvas);
      ['loadedmetadata', 'durationchange', 'resize', 'canplay'].forEach(tell);
    },
    close() {
      const played = soft.playing;
      worn = false;
      soft.close();
      for (const k of Object.keys(answers)) delete video[k];
      video.removeEventListener('volumechange', loud);
      canvas.remove();
      if (played) tell('pause');
    },
  };
}
