// Main thread: file handling, controls and display. The player itself runs in
// sid-worklet.js on the audio thread.
const $ = (id) => document.getElementById(id);
const el = {
  player: $('player'), file: $('file'), title: $('title'), by: $('by'), tags: $('tags'),
  play: $('playBtn'), prev: $('prevBtn'), next: $('nextBtn'), song: $('song'),
  model: $('model'), clock: $('clock'), speed: $('speed'), vol: $('vol'), time: $('time'), scope: $('scope'), roll: $('roll'),
  filter: $('filterline'), status: $('status'), viz: $('viz'), fs: $('fsBtn'), fsTitle: $('fsTitle'),
};
// The voice rows: three in the page, three more for each further SID chip of a tune
// (setChips). voices[v] is voice v of the tune: 0 to 2 the first chip, 3 to 5 the second.
const voiceRow = (v) => ({ row: v, note: v.querySelector('.note'), wave: v.querySelector('.wave') });
let voices = [...document.querySelectorAll('button.voice')].map(voiceRow);
let chips = 1;
let muted = 0;   // bit 0 is voice 1; kept across tunes
// How the roll tells the chips apart: the first draws solid, the second in dashes, the
// third in dots. Seconds of tune per dash, and the part of it drawn.
const CHIP_DASH = [null, [0.16, 0.6], [0.08, 0.3]];
const CHIP_MARK = ['', ' ╌', ' ┈'];

// Changed whenever player.js, sid-worklet.js or sid_web.wasm change together, so a browser
// or a host that caches them never pairs a new script with an old worklet or wasm.
const BUILD = '20270101a';
const EXTRA_BYTES = 50;      // a second and third chip's registers per frame, from the wasm
const PAL_CLOCK = 985248;
let chipClock = PAL_CLOCK;   // chip cycles per second of the loaded tune's machine (the wasm reports it)
const FRAME_BYTES = 37;      // per-frame record from the wasm; layout in crates/sid-web/src/lib.rs
const DIGI_MIN_CHANGES = 8;  // volume changes in one play call that count as sample playback
const digiUi = { row: document.querySelector('.voice[data-v="d"]'), rate: document.querySelector('.voice[data-v="d"] .wave') };
const NOTES = ['C', 'C#', 'D', 'D#', 'E', 'F', 'F#', 'G', 'G#', 'A', 'A#', 'B'];

let ctx = null, node = null, gain = null, analyser = null, ready = null;
let sid = null;            // ArrayBuffer of the loaded file
let fileName = '';
let songs = 0, song = 0;
let playing = false, loaded = false;
let scopeBuf = null;

// Piano roll: one entry per call of the tune's play routine, newest last. p[v] is the
// voice's pitch as a fractional MIDI note (so vibrato and slides show), or null when the
// voice is not sounding; z[v] marks noise, which has no real pitch.
const ROLL_SECONDS = 8, ROLL_LOW = 12, ROLL_HIGH = 108;   // C0 to C8
const SCOPE_SHOWN = 1024;   // samples drawn by the oscilloscope
const scopePrev = new Float32Array(SCOPE_SHOWN);   // the trace drawn last time
const DIGI_LANE = 40;   // CSS px at the bottom of the roll for sample playback
let roll = [];
let now = 0;
// Tune time against the audio clock: at audio-clock time `at`, `seconds` of the tune had
// been handed to the output. The roll's "now" is read off this every frame, so it scrolls smoothly
// instead of stepping when a message arrives.
// rate is the tune's speed, 1 normally: tune seconds per second of sound.
let clock = { seconds: 0, at: 0, rate: 1 };
let raf = 0;   // the pending animation frame, 0 when none

// How long rendered audio takes to the speakers, in seconds. Firefox is never asked: reading
// outputLatency there can hang the page for good (Firefox 161, Linux), so a typical value
// stands in. Other browsers are asked once a second, and for every frame in the first two
// seconds: Chrome starts at 0 and takes most of a second to reach the real value.
const ASSUMED_LATENCY = 0.04;
const FIREFOX = CSS.supports('-moz-appearance', 'none');
let latency = ASSUMED_LATENCY, latencyRead = -Infinity;
function outputDelay() {
  if (!FIREFOX && (ctx.currentTime < 2 || performance.now() - latencyRead > 1000)) {
    latencyRead = performance.now();
    latency = (ctx.baseLatency || 0) + (ctx.outputLatency || 0);
  }
  return latency;
}

// Tune time being heard right now. Rendered audio reaches the speakers one output latency
// later, so the display is held back by that much.
function heardNow() {
  const running = playing ? ctx.currentTime - clock.at : 0;
  return Math.max(0, clock.seconds + (running - outputDelay()) * clock.rate);
}

function setStatus(text) { el.status.textContent = text || ''; el.status.title = text || ''; }

// The audio context can only start from a user gesture, so everything is built on the
// first file pick, drop or click.
function audio() {
  if (ready) return ready;
  ready = (async () => {
    ctx = new AudioContext({ latencyHint: 'playback' });
    const [wasm] = await Promise.all([
      fetch('sid_web.wasm?v=' + BUILD).then((r) => {
        if (!r.ok) throw new Error('sid_web.wasm not found; run scripts/build-web.sh');
        return r.arrayBuffer();
      }),
      ctx.audioWorklet.addModule('sid-worklet.js?v=' + BUILD),
    ]);
    node = new AudioWorkletNode(ctx, 'sid-processor', { numberOfInputs: 0, outputChannelCount: [2] });
    analyser = ctx.createAnalyser();
    analyser.fftSize = 4096;   // SCOPE_SHOWN are drawn; the rest is room to find a trigger
    scopeBuf = new Float32Array(analyser.fftSize);
    // The resonant filter can push the chip past full scale, so the default volume
    // leaves headroom; the browser clamps whatever still exceeds it.
    gain = ctx.createGain();
    gain.gain.value = el.vol.value / 100;
    node.connect(gain);
    gain.connect(analyser);
    analyser.connect(ctx.destination);
    node.port.onmessage = (e) => onWorklet(e.data);
    // Set before the first tune was opened: the worklet did not exist yet.
    node.port.postMessage({ type: 'speed', percent: Number(el.speed.value) });
    node.port.postMessage({ type: 'muted', voices: muted });
    await new Promise((resolve) => {
      const first = (e) => { if (e.data.type === 'ready') { node.port.removeEventListener('message', first); resolve(); } };
      node.port.addEventListener('message', first);
      node.port.postMessage({ type: 'wasm', bytes: wasm }, [wasm]);
    });
  })();
  ready.catch((err) => { ready = null; setStatus('Could not start audio: ' + err.message); });
  return ready;
}

// The context is still suspended after a load: say so, and start it on the next click or
// key, which every browser takes as a gesture.
let waiting = false;
function waitForGesture() {
  const started = () => { if (ctx.state === 'running' && waiting) { waiting = false; setStatus(''); } };
  ctx.addEventListener('statechange', started, { once: true });
  if (waiting) return;
  waiting = true;
  setStatus('Click anywhere to start the sound.');
  const go = () => {
    document.removeEventListener('pointerdown', go, true);
    document.removeEventListener('keydown', go, true);
    ctx.resume().then(started, () => {});
  };
  document.addEventListener('pointerdown', go, true);
  document.addEventListener('keydown', go, true);
}

// play false: the tune is loaded and left paused, and the context is not started (the
// tune opened with the page, before any gesture). Play starts it.
let startPlaying = true;
async function load(subsong, play = true) {
  if (!sid) return;
  try {
    await audio();
  } catch { return; }
  // Waited for a moment only: a browser that does not count the drop of a file as a
  // gesture leaves the context suspended and this promise open until the next click,
  // and the tune did not load until a second try.
  if (play) {
    await Promise.race([ctx.resume().catch(() => {}), new Promise((resolve) => setTimeout(resolve, 300))]);
    if (ctx.state === 'running') setStatus('');
    else waitForGesture();
  }
  startPlaying = play;
  // The worklet gets its own copy; the original stays here for song and chip changes.
  node.port.postMessage({ type: 'load', bytes: sid.slice(0), subsong, model: Number(el.model.value), clock: Number(el.clock.value), play });
}

function onWorklet(m) {
  if (m.type === 'loaded') {
    loaded = m.ok;
    if (!m.ok) {
      el.title.textContent = fileName;
      el.by.textContent = '';
      el.tags.replaceChildren();
      setStatus('Cannot play this file: ' + m.text);
      setPlaying(false);
      updateButtons();
      return;
    }
    const [name, author, released, count, sel, host, hz, clockHz, chip, chipCount, about] = m.text.split('\n');
    songs = Number(count); song = Number(sel);
    chipClock = Number(clockHz) || PAL_CLOCK;
    el.title.textContent = name || fileName;
    el.title.title = el.title.textContent;
    el.fsTitle.textContent = [el.title.textContent, author].filter(Boolean).join(' · ');
    el.by.textContent = [author, released].filter(Boolean).join(' · ');
    el.tags.replaceChildren(...[host.toUpperCase() + ' host', hz + ' Hz play rate', chipClock === PAL_CLOCK ? 'PAL' : 'NTSC', 'MOS ' + chip]
      .map((t) => Object.assign(document.createElement('span'), { className: 'tag', textContent: t })));
    el.song.textContent = (song + 1) + '/' + songs;
    el.time.textContent = '0:00';
    roll = []; now = 0;
    clock = { seconds: 0, at: ctx.currentTime, rate: Number(el.speed.value) / 100 };
    setPlaying(startPlaying);
    updateButtons();
    // A file for two or three chips: all are played, summed to one channel.
    setChips(Number(chipCount) || 1);
    const said = [about || ''];
    if (chips > 1) said.push('This file is written for ' + chips + ' SID chips, played together. On the roll the second is dashed' + (chips > 2 ? ' and the third dotted.' : '.'));
    if (said.some(Boolean)) setStatus(said.filter(Boolean).join(' '));
  } else if (m.type === 'frames') {
    // seconds is how much audio has been rendered; each frame carries its own time.
    // A worklet script from before `at` existed (a stale cached copy) sends none; without
    // the fallback the clock would be NaN and the roll would stop drawing.
    clock = { seconds: m.seconds, at: Number.isFinite(m.at) ? m.at : ctx.currentTime, rate: (m.speed || 100) / 100 };
    const view = new DataView(m.frames.buffer);
    for (let i = 0; i < m.count; i++) {
      const at = i * FRAME_BYTES;
      const cycle = view.getUint32(at, true) + view.getUint32(at + 4, true) * 4294967296;
      const digi = { changes: view.getUint16(at + 33, true), min: m.frames[at + 35], max: m.frames[at + 36] };
      const regs = [m.frames.subarray(at + 8, at + 33)];
      for (let c = 1; c < chips && m.extra; c++) regs.push(m.extra.subarray(i * EXTRA_BYTES + (c - 1) * 25, i * EXTRA_BYTES + c * 25));
      showState(regs, cycle / chipClock, digi);
    }
    const s = Math.floor(m.seconds);
    el.time.textContent = Math.floor(s / 60) + ':' + String(s % 60).padStart(2, '0');
  } else if (m.type === 'stopped') {
    loaded = false;
    setPlaying(false);
    updateButtons();
    setStatus('Playback stopped: ' + m.text);
  }
}

function setPlaying(on) {
  playing = on;
  el.play.textContent = on ? 'Pause' : 'Play';
  if (on) schedule();
  else { voices.forEach((v) => v.row.classList.remove('on')); digiUi.row.classList.remove('on'); }
}

function updateButtons() {
  el.play.disabled = !loaded;
  el.prev.disabled = !loaded || song <= 0;
  el.next.disabled = !loaded || song >= songs - 1;
}

function toggle() {
  if (!loaded || !node) return;
  ctx.resume();
  // Freeze or restart the display clock where it is: while paused no messages arrive.
  clock = { seconds: clock.seconds + (playing ? ctx.currentTime - clock.at : 0) * clock.rate, at: ctx.currentTime, rate: clock.rate };
  node.port.postMessage({ type: 'play', on: !playing });
  setPlaying(!playing);
}

// The rows for a tune's chips: the page has the first chip's, the others' are made here.
function setChips(n) {
  if (n === chips) return;
  chips = n;
  const box = document.querySelector('.voices');
  for (const v of voices.splice(3)) v.row.remove();
  for (const gap of box.querySelectorAll('.gap')) gap.remove();
  for (let v = 3; v < 3 * n; v++) {
    const row = voices[v % 3].row.cloneNode(true);
    row.classList.remove('on', 'muted');
    row.classList.add('more');
    row.querySelector('.n').textContent = 'V' + (v + 1) + CHIP_MARK[Math.floor(v / 3)];
    row.setAttribute('aria-label', 'Mute voice ' + (v + 1));
    row.title = 'Mute voice ' + (v + 1) + ' (key ' + (v + 1) + '), chip ' + (Math.floor(v / 3) + 1);
    // Three to a line under the first chip's: on a wide screen the fourth column, where
    // the samples row is, gets an empty cell (hidden where the rows stack: style.css).
    if (v > 3 && v % 3 === 0) box.append(Object.assign(document.createElement('div'), { className: 'gap' }));
    box.append(row);
    voices.push(voiceRow(row));
    row.addEventListener('click', () => { row.blur(); toggleMute(v); });
  }
  // Mutes of chips this tune does not have are dropped.
  muted &= (1 << (3 * n)) - 1;
  voices.forEach((voice, v) => showMute(v));
  if (node) node.port.postMessage({ type: 'muted', voices: muted });
}

// One call of the tune's play routine: regs is the 25 registers of each chip after it,
// seconds when it ran.
function showState(regs, seconds, digi) {
  const r = regs[0];
  // d: the volume register's range during this call when it was playing samples.
  const sampled = digi.changes >= DIGI_MIN_CHANGES;
  const entry = { t: seconds, p: new Array(voices.length).fill(null), z: new Array(voices.length).fill(false), d: sampled ? [digi.min, digi.max] : null };
  const prev = roll[roll.length - 1];
  digiUi.row.classList.toggle('on', sampled);
  // As heard: the tune's own seconds pass faster or slower than the sound's.
  digiUi.rate.textContent = sampled && prev && seconds > prev.t
    ? (digi.changes / (seconds - prev.t) * clock.rate / 1000).toFixed(1) + ' kHz' : '';
  for (let v = 0; v < voices.length; v++) {
    const r = regs[Math.floor(v / 3)];
    if (!r) break;
    const b = (v % 3) * 7;
    const hz = (r[b] | (r[b + 1] << 8)) * chipClock / 16777216;
    const ctl = r[b + 4];
    const ui = voices[v];
    const sounding = (ctl & 1) === 1 && (ctl & 0xf0) !== 0;
    if (hz > 8) {
      const midi = 69 + 12 * Math.log2(hz / 440);
      const k = Math.round(midi);
      ui.note.textContent = NOTES[((k % 12) + 12) % 12] + (Math.floor(k / 12) - 1);
      if (sounding) { entry.p[v] = midi; entry.z[v] = (ctl & 0xf0) === 0x80; }
    } else {
      ui.note.textContent = '---';
    }
    ui.row.classList.toggle('on', sounding);
    const w = [];
    if (ctl & 0x10) w.push('tri');
    if (ctl & 0x20) w.push('saw');
    if (ctl & 0x40) w.push('pulse ' + Math.round(((r[b + 2] | ((r[b + 3] & 15) << 8)) / 4095) * 100) + '%');
    if (ctl & 0x80) w.push('noise');
    if (ctl & 0x02) w.push('sync');
    if (ctl & 0x04) w.push('ring');
    ui.wave.textContent = w.join(' ');
  }
  roll.push(entry);
  // Keep a little more than is visible: the display runs behind by the output latency.
  while (roll.length && roll[0].t < seconds - ROLL_SECONDS - 2) roll.shift();
  const cutoff = (r[22] << 3) | (r[21] & 7);
  const routed = [1, 2, 3].filter((i) => r[23] & (1 << (i - 1)));
  const mode = [[0x10, 'low-pass'], [0x20, 'band-pass'], [0x40, 'high-pass']].filter(([bit]) => r[24] & bit).map(([, n]) => n);
  el.filter.textContent = routed.length && mode.length
    ? 'filter: ' + mode.join(' + ') + ' on V' + routed.join(' V') + ', cutoff ' + cutoff + '/2047, resonance ' + (r[23] >> 4) + '/15'
    : 'filter: off';
}

function fit(c) {
  const w = Math.round(c.clientWidth * devicePixelRatio), h = Math.round(c.clientHeight * devicePixelRatio);
  if (c.width !== w || c.height !== h) { c.width = w; c.height = h; }
  return [c.getContext('2d'), w, h];
}

// One draw loop at most. setPlaying(true) runs on every song change and every resume;
// without the guard each of those would start another loop on top of the running one.
function schedule() {
  if (!raf) raf = requestAnimationFrame(draw);
}

function draw() {
  raf = 0;
  if (!playing || !analyser) return;
  // Ask for the next frame first: an error while drawing must not end the loop.
  schedule();
  drawScope();
  drawRoll();
}

function drawRoll() {
  now = heardNow();
  const [g, w, full] = fit(el.roll);
  const css = getComputedStyle(document.documentElement);
  const dpr = devicePixelRatio;
  // The notes get the canvas minus a lane at the bottom for sample playback.
  const lane = DIGI_LANE * dpr, h = full - lane;
  const y = (midi) => h - ((midi - ROLL_LOW) / (ROLL_HIGH - ROLL_LOW)) * h;
  const x = (t) => w - ((now - t) / ROLL_SECONDS) * w;
  g.clearRect(0, 0, w, full);
  // One line per octave, labelled at its C.
  g.strokeStyle = css.getPropertyValue('--border');
  g.fillStyle = css.getPropertyValue('--muted');
  g.font = (10 * dpr) + 'px ' + css.getPropertyValue('--mono');
  g.lineWidth = 1;
  for (let m = ROLL_LOW + 12; m < ROLL_HIGH; m += 12) {
    const yy = Math.round(y(m)) + 0.5;
    g.beginPath(); g.moveTo(0, yy); g.lineTo(w, yy); g.stroke();
    g.fillText('C' + (m / 12 - 1), 4 * dpr, yy - 3 * dpr);
  }
  g.lineWidth = 3 * dpr;
  g.lineCap = 'round';
  for (let v = 0; v < voices.length; v++) {
    g.strokeStyle = css.getPropertyValue('--v' + (v % 3 + 1));
    const dash = CHIP_DASH[Math.floor(v / 3)];
    for (let i = 1; i < roll.length; i++) {
      const a = roll[i - 1], b = roll[i];
      if (b.p[v] == null) continue;
      // Dashes are cut in tune time, so they move along with the notes.
      if (dash && (b.t / dash[0]) % 1 > dash[1]) continue;
      g.globalAlpha = b.z[v] ? 0.35 : 1;
      g.beginPath();
      // A jump of more than a semitone is a new note (or an arpeggio step), drawn as a
      // step; anything smaller is vibrato or a slide, drawn as a slope.
      const from = a.p[v] != null && Math.abs(a.p[v] - b.p[v]) < 1 ? a.p[v] : b.p[v];
      g.moveTo(x(a.t), y(from));
      g.lineTo(x(b.t), y(b.p[v]));
      g.stroke();
    }
  }
  g.globalAlpha = 1;

  // Sample lane: digitized sound is played by rewriting the 4-bit volume register
  // thousands of times a second. Each play call contributes one bar spanning the lowest
  // and highest value it wrote, which draws the sample's envelope like a waveform.
  g.strokeStyle = css.getPropertyValue('--border');
  g.lineWidth = 1;
  g.beginPath(); g.moveTo(0, Math.round(h) + 0.5); g.lineTo(w, Math.round(h) + 0.5); g.stroke();
  g.fillStyle = css.getPropertyValue('--muted');
  g.fillText('samples', 4 * dpr, h + 12 * dpr);
  g.fillStyle = css.getPropertyValue('--v4');
  const pad = 4 * dpr, span = lane - 2 * pad;
  const ly = (nibble) => h + pad + (1 - nibble / 15) * span;
  for (let i = 1; i < roll.length; i++) {
    const a = roll[i - 1], b = roll[i];
    if (!b.d) continue;
    const x0 = x(a.t), top = ly(b.d[1]);
    g.fillRect(x0, top, Math.max(1, x(b.t) - x0 + 0.5), Math.max(dpr, ly(b.d[0]) - top));
  }
}

// Where to start drawing so the trace stands still. A SID waveform often crosses zero
// several times per period, so "the first rising zero crossing" keeps jumping between
// them. Instead every rising crossing is a candidate, and the one whose following window
// looks most like the trace drawn last time wins.
function scopeTrigger(buf, n) {
  const last = buf.length - n;
  let best = 0, bestCost = Infinity;
  // Crossings are found on a short moving average, with hysteresis, so noise and
  // sample playback do not produce a candidate at every other sample.
  const W = 8;
  let sum = 0, peak = 0;
  for (let i = 0; i < buf.length; i++) peak = Math.max(peak, Math.abs(buf[i]));
  const arm = -0.05 * peak;
  for (let i = 0; i < W; i++) sum += buf[i];
  let armed = false, candidates = 0;
  for (let i = W; i < last && candidates < 64; i++) {
    const before = sum;
    sum += buf[i] - buf[i - W];
    if (before < arm * W) armed = true;
    if (armed && before < 0 && sum >= 0) {
      armed = false;
      candidates++;
      const at = i - W / 2;
      let cost = 0;
      for (let k = 0; k < n; k += 4) cost += Math.abs(buf[at + k] - scopePrev[k]);
      if (cost < bestCost) { bestCost = cost; best = at; }
    }
  }
  return best;
}

function drawScope() {
  const [g, w, h] = fit(el.scope);
  analyser.getFloatTimeDomainData(scopeBuf);
  const n = SCOPE_SHOWN;
  const start = scopeTrigger(scopeBuf, n);
  scopePrev.set(scopeBuf.subarray(start, start + n));
  g.clearRect(0, 0, w, h);
  g.lineWidth = 1.5 * devicePixelRatio;
  g.strokeStyle = getComputedStyle(document.documentElement).getPropertyValue('--accent');
  g.beginPath();
  for (let i = 0; i < n; i++) {
    const x = (i / (n - 1)) * w;
    const y = h / 2 - scopeBuf[start + i] * h * 0.45;
    if (i === 0) g.moveTo(x, y); else g.lineTo(x, y);
  }
  g.stroke();
}

async function openFile(f) {
  if (!f) return;
  // The wasm's input buffer (IN_CAP in crates/sid-web/src/lib.rs): room for a song as JSON.
  if (f.size > 4194304) { setStatus('That file is too large to be a .sid tune or a song.'); return; }
  fileName = f.name;
  // Started here, inside the pick or the drop: after the file has been read the browser
  // no longer takes this for the user's own action.
  audio().then(() => ctx.resume(), () => {}).catch(() => {});
  if (ctx) ctx.resume().catch(() => {});
  sid = await f.arrayBuffer();
  load(-1);
}

// The top menu collapses on narrow screens (see the nav rules in style.css).
{
  const nav = document.querySelector('nav'), btn = $('menuBtn');
  const setOpen = (on) => { nav.classList.toggle('open', on); btn.setAttribute('aria-expanded', String(on)); };
  btn.addEventListener('click', () => setOpen(!nav.classList.contains('open')));
  $('navLinks').addEventListener('click', (e) => { if (e.target.closest('a')) setOpen(false); });
  document.addEventListener('click', (e) => { if (!nav.contains(e.target)) setOpen(false); });
  document.addEventListener('keydown', (e) => { if (e.key === 'Escape') setOpen(false); });
}

// The bundled demo tunes: written for this project, so they can be shipped.
async function openDemo(path, play = true) {
  try {
    const r = await fetch(path + '?v=' + BUILD);
    if (!r.ok) throw new Error(r.status + ' ' + r.statusText);
    // The page's own tune came after the visitor opened one: theirs stays.
    if (!play && sid) return;
    fileName = path.split('/').pop();
    sid = await r.arrayBuffer();
    load(-1, play);
  } catch (e) {
    setStatus('Cannot fetch ' + path + ': ' + e.message);
  }
}
for (const b of document.querySelectorAll('button.demo')) {
  b.addEventListener('click', () => { b.blur(); openDemo(b.dataset.tune); });
}

el.file.addEventListener('change', () => openFile(el.file.files[0]));
el.play.addEventListener('click', toggle);
el.prev.addEventListener('click', () => load(song - 1));
el.next.addEventListener('click', () => load(song + 1));
el.model.addEventListener('change', () => { if (sid) load(song); });
el.clock.addEventListener('change', () => { if (sid) load(song); });
// Speed and muting act on the playing tune; the worklet keeps both for the next one.
el.speed.addEventListener('change', () => {
  el.speed.blur();
  if (!node) return;
  // The display clock goes on from where it is, at the new rate, until the worklet's
  // next message says exactly where the tune is.
  const rate = Number(el.speed.value) / 100;
  clock = { seconds: clock.seconds + (playing ? ctx.currentTime - clock.at : 0) * clock.rate, at: ctx.currentTime, rate };
  node.port.postMessage({ type: 'speed', percent: Number(el.speed.value) });
});
function showMute(v) {
  voices[v].row.classList.toggle('muted', (muted >> v & 1) === 1);
  voices[v].row.setAttribute('aria-pressed', String((muted >> v & 1) === 1));
}
function toggleMute(v) {
  if (v >= voices.length) return;
  muted ^= 1 << v;
  showMute(v);
  if (node) node.port.postMessage({ type: 'muted', voices: muted });
}
voices.forEach((voice, v) => voice.row.addEventListener('click', () => { voice.row.blur(); toggleMute(v); }));
el.vol.addEventListener('input', () => { if (gain) gain.gain.value = el.vol.value / 100; });

for (const type of ['dragenter', 'dragover']) {
  el.player.addEventListener(type, (e) => { e.preventDefault(); el.player.classList.add('drag'); });
}
for (const type of ['dragleave', 'drop']) {
  el.player.addEventListener(type, (e) => { e.preventDefault(); el.player.classList.remove('drag'); });
}
el.player.addEventListener('drop', (e) => openFile(e.dataTransfer.files[0]));

function toggleFullscreen() {
  if (document.fullscreenElement) document.exitFullscreen();
  else el.viz.requestFullscreen().catch((err) => setStatus('Full screen is not available: ' + err.message));
}

el.fs.disabled = !document.fullscreenEnabled;
// Drop the focus after a click: a focused button would take the next Space as a click
// and leave full screen when the visitor meant to pause.
el.fs.addEventListener('click', () => { el.fs.blur(); toggleFullscreen(); });
document.addEventListener('fullscreenchange', () => {
  // The canvases changed size. While playing the next frame redraws them; when paused
  // nothing would, so redraw once here.
  if (!playing && analyser) { drawScope(); drawRoll(); }
});

document.addEventListener('keydown', (e) => {
  const tag = e.target.tagName;
  if (/^(INPUT|SELECT|TEXTAREA)$/.test(tag)) return;
  // Space on a focused button or link is that control's own key; F belongs to no control.
  if (e.code === 'Space' && !/^(BUTTON|A)$/.test(tag)) { e.preventDefault(); toggle(); }
  else if (e.ctrlKey || e.metaKey || e.altKey) return;
  else if (e.code === 'KeyF') toggleFullscreen();
  else if (/^Digit[1-9]$/.test(e.code)) toggleMute(Number(e.code[5]) - 1);
});

if (location.protocol === 'file:') {
  setStatus('Opened from disk. The player needs http: run "node scripts/serve.mjs" and open the address it prints.');
}

// The page opens with a tune loaded and paused, so Play works at once.
if (location.protocol !== 'file:') openDemo('tunes/clean_room.sid', false);
