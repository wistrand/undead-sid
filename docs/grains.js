// Main thread of the grain lab (grains.html): the controls and the picture. The sound is
// made in grains-worklet.js by the wasm engine of crates/sid-grains-web; nothing here
// touches a sample.
'use strict';

// Changed whenever grains.js, grains-worklet.js or sid_grains.wasm change together, with
// the ?v= in grains.html.
const BUILD = '20270102f';
const statsLine = document.createElement('span');
// Chips made for the pool. "grains at once" picks how many of them are used.
const POOL = 64;

const $ = (id) => document.getElementById(id);
const el = {};
for (const id of ['player', 'file', 'title', 'by', 'tags', 'playBtn', 'prevBtn', 'nextBtn', 'song', 'model', 'chip', 'clock', 'seconds', 'source', 'note', 'vol', 'map', 'stats', 'frozen', 'auto', 'keys', 'skip', 'hold', 'abs', 'voices', 'place', 'filter', 'fmode', 'piano', 'status',
  'scan', 'length', 'density', 'scatter', 'max', 'pitch', 'detune', 'cutoff', 'spread', 'level', 'attack', 'jitter', 'pw', 'pws', 'fcut', 'fres', 'drive', 'twin', 'split']) el[id] = $(id);

const SLIDERS = {
  scan: (v) => v.toFixed(2) + 'x',
  length: (v) => v + ' ms',
  density: (v) => v.toFixed(1) + ' /s',
  scatter: (v) => v + ' ms',
  max: (v) => String(v),
  pitch: (v) => (v > 0 ? '+' : '') + v.toFixed(1) + ' st',
  detune: (v) => v + ' ct',
  cutoff: (v) => (v > 0 ? '+' : '') + v.toFixed(1) + ' st',
  spread: (v) => v.toFixed(2),
  level: (v) => v.toFixed(2),
  jitter: (v) => v + ' %',
  pw: (v) => (v > 0 ? '+' : '') + v,
  pws: (v) => '+/-' + v,
  fcut: (v) => String(v),
  fres: (v) => String(v),
  drive: (v) => v.toFixed(2) + 'x',
  twin: (v) => v ? v + ' ct' : 'off',
  split: (v) => v ? (v / 100).toFixed(1) + ' st' : 'off',
  attack: (v) => v + ' %, ' + Math.round(v / 100 * Number(el.length.value)) + ' ms',
};

// The prototype's presets, as starting points: start (s), frozen, then the sliders.
const PRESETS = {
  amber: { start: 1.6, frozen: false, length: 360, density: 24, scatter: 240, pitch: 0, detune: 24, cutoff: 0 },
  glass: { start: 2.31, frozen: true, length: 520, density: 26, scatter: 65, pitch: 12, detune: 9, cutoff: 7 },
  rain: { start: 1.2, frozen: false, length: 65, density: 38, scatter: 1000, pitch: 7, detune: 700, cutoff: 10 },
  orbit: { start: 3.35, frozen: false, length: 590, density: 18, scatter: 400, pitch: -12, detune: 14, cutoff: -9 },
  // Made here for a full sound: long grains well overlapped, uneven, wide.
  pad: { frozen: false, length: 700, density: 10, scatter: 90, pitch: 0, detune: 9, cutoff: 0, spread: 0.85, attack: 35, jitter: 60 },
  deep: { frozen: false, length: 900, density: 9, scatter: 150, pitch: 0, detune: 14, cutoff: 0, spread: 1, attack: 45, jitter: 70 },
  single: { start: 1.3, frozen: true, length: 240, density: 2, scatter: 0, pitch: 0, detune: 0, cutoff: 0 },
};

let ctx = null, node = null, gain = null, ready = null;
let fileBytes = null, fileName = '';
let tune = null;            // what the last capture said about itself
let subsong = -1;
let playing = false;
let state = { grains: new Uint32Array(0), count: 0, cursor: 0, started: 0, dropped: 0, load: 0, longest: -1, peak: 0 };
let peakHold = 0, loadHold = 0, captures = 0;
let resumes = 0, resuming = false;   // the asks to start the sound counted, so a late answer to an old one is dropped
const NEED_CLICK = 'Press Play to start the sound.';
let quiet = false;          // the next capture does not start playing (a file brought back on a reload)
let stateAt = 0;            // performance.now() when the last report came

function setStatus(text) { el.status.textContent = text || ''; el.status.title = text || ''; }

function settings() {
  const v = (id) => Number(el[id].value);
  // Grains that overlap add up: by default the level is scaled by how many do.
  const overlap = Math.max(1, v('density') * v('length') / 1000);
  return {
    frozen: el.frozen.checked,
    scan: v('scan'),
    length: v('length'),
    density: v('density'),
    scatter: v('scatter'),
    pitch: Math.round(v('pitch') * 100),
    detune: v('detune'),
    cutoff: Math.round(v('cutoff') * 100),
    spread: v('spread'),
    attack: v('attack') / 100,
    jitter: v('jitter') / 100,
    seekSound: el.skip.checked,
    voices: Number(el.voices.value),
    hold: el.hold.checked,
    pulse: v('pw'),
    pulseScatter: v('pws'),
    bus: el.filter.value !== 'own',
    follow: el.filter.value === 'follow',
    busMode: Number(el.fmode.value),
    busCutoff: v('fcut'),
    busResonance: v('fres'),
    drive: v('drive'),
    place: Number(el.place.value),
    twin: v('twin'),
    split: v('split'),
    level: el.auto.checked ? v('level') / Math.sqrt(overlap) : v('level'),
  };
}

// The sliders, boxes and lists are kept in the browser between visits, as the file is.
const SETTINGS = 'undead-sid.grains.settings';
const BOXES = ['frozen', 'auto', 'skip', 'hold', 'abs'];
const LISTS = ['voices', 'place', 'filter', 'fmode'];
function keepSettings() {
  const kept = {};
  for (const id in SLIDERS) kept[id] = el[id].value;
  for (const id of BOXES) kept[id] = el[id].checked;
  for (const id of LISTS) kept[id] = el[id].value;
  try { localStorage.setItem(SETTINGS, JSON.stringify(kept)); } catch (err) { /* no storage: nothing kept */ }
}
function restoreSettings() {
  let kept = null;
  try { kept = JSON.parse(localStorage.getItem(SETTINGS)); } catch (err) { return; }
  if (!kept || typeof kept !== 'object') return;
  // A range input keeps a value within its own limits; a list only one it has.
  for (const id in SLIDERS) if (id in kept && Number.isFinite(Number(kept[id]))) el[id].value = kept[id];
  for (const id of BOXES) if (typeof kept[id] === 'boolean') el[id].checked = kept[id];
  for (const id of LISTS) if ([...el[id].options].some((o) => o.value === kept[id])) el[id].value = kept[id];
}

function send() {
  keepSettings();
  for (const id in SLIDERS) el[id].nextElementSibling.textContent = SLIDERS[id](Number(el[id].value));
  if (node) node.port.postMessage({ type: 'set', settings: settings(), max: Number(el.max.value) });
}

// The audio context can only start from a user gesture, so everything is built on the
// first file pick, drop or click.
function audio() {
  if (ready) return ready;
  ready = (async () => {
    ctx = new AudioContext({ latencyHint: 'playback' });
    // Stopped from outside (the browser, the system): the button follows.
    ctx.onstatechange = () => {
      if (ctx.state === 'running') { resuming = false; if (el.status.textContent === NEED_CLICK) setStatus(''); }
      else if (playing && !resuming) setPlaying(false);
    };
    const [wasm] = await Promise.all([
      fetch('sid_grains.wasm?v=' + BUILD).then((r) => {
        if (!r.ok) throw new Error('sid_grains.wasm not found; run scripts/build-web.sh');
        return r.arrayBuffer();
      }),
      ctx.audioWorklet.addModule('grains-worklet.js?v=' + BUILD),
    ]);
    node = new AudioWorkletNode(ctx, 'grain-processor', { numberOfInputs: 0, outputChannelCount: [2] });
    gain = ctx.createGain();
    gain.gain.value = el.vol.value / 100;
    node.connect(gain);
    gain.connect(ctx.destination);
    await new Promise((resolve) => {
      node.port.onmessage = (e) => { if (e.data.type === 'ready') resolve(); };
      node.port.postMessage({ type: 'wasm', bytes: wasm }, [wasm]);
    });
    node.port.onmessage = (e) => onWorklet(e.data);
    send();
    node.port.postMessage({ type: 'gated', on: el.keys.checked });
  })();
  ready.catch((err) => { ready = null; setStatus(String(err.message || err)); });
  return ready;
}

const NOTE_NAMES = ['C', 'C#', 'D', 'D#', 'E', 'F', 'F#', 'G', 'G#', 'A', 'A#', 'B'];

// One note of an instrument of the tune in place of the tune.
function captureInstrument() {
  if (!node || !tune) return;
  const index = Number(el.source.value);
  if (index < 0) { capture(); return; }
  setPlaying(false);
  setStatus('Capturing instrument ' + (index + 1) + '...');
  el.playBtn.disabled = true;
  node.port.postMessage({ type: 'instrument', index, midi: -1, seconds: Number(el.note.value) || 4 });
}

async function capture() {
  if (!fileBytes) return;
  await audio();
  setPlaying(false);
  el.source.value = '-1';
  setStatus('Capturing ' + fileName + '...');
  el.playBtn.disabled = true;
  node.port.postMessage({
    type: 'load', bytes: fileBytes.slice(0), subsong, model: Number(el.model.value), clock: Number(el.clock.value),
    chip: Number(el.chip.value), seconds: Number(el.seconds.value) || 60, pool: POOL,
  });
}

function setPlaying(on) {
  playing = on && !!tune;
  if (node) node.port.postMessage({ type: 'play', on: playing });
  el.playBtn.textContent = playing ? 'Stop' : 'Play';
  if (playing && ctx.state !== 'running') {
    // The browser gives sound only after a click or a key on the page. Where it does
    // not (a capture started by a reload, say), the button must not say it plays.
    const asked = ++resumes;
    resuming = true;
    ctx.resume().catch(() => {});
    setTimeout(() => {
      if (asked !== resumes) return;
      resuming = false;
      if (playing && ctx.state !== 'running') { setPlaying(false); setStatus(NEED_CLICK); }
    }, 400);
  }
}

function seek(seconds) {
  if (!tune || !node) return;
  const s = Math.max(0, Math.min(tune.seconds, seconds));
  state.cursor = s;
  node.port.postMessage({ type: 'seek', seconds: s });
}

function onWorklet(m) {
  if (m.type === 'loaded') {
    if (!m.ok) quiet = false;
    if (!m.ok && m.kept) {
      el.playBtn.disabled = false;
      setStatus(m.text);
      return;
    }
    if (!m.ok) {
      tune = null;
      el.source.disabled = true;
      el.title.textContent = 'No tune captured';
      el.playBtn.disabled = true;
      setStatus(m.text);
      return;
    }
    const f = m.text.split('\n');
    tune = { name: f[0], author: f[1], released: f[2], songs: Number(f[3]), subsong: Number(f[4]), host: f[5], clock: Number(f[6]), model: f[7], sids: Number(f[8]), seconds: Number(f[9]), samples: Number(f[10]), writes: Number(f[11]), checkpoints: Number(f[12]), stopped: f[13] };
    subsong = tune.subsong;
    tune.alone = m.instrument !== undefined;
    // An instrument is one note of a known pitch: the keys then play real notes.
    tune.root = tune.alone && roots[m.instrument] != null ? roots[m.instrument] : null;
    el.piano.classList.toggle('absolute', tune.root !== null);
    const alone = m.instrument !== undefined;
    el.title.textContent = (tune.name || fileName) + (alone ? ': ' + el.source.selectedOptions[0].textContent : '');
    el.by.textContent = [tune.author, tune.released].filter(Boolean).join(' / ');
    el.tags.replaceChildren(...[tune.host, tune.model, tune.clock === 985248 ? 'PAL' : 'NTSC', tune.seconds.toFixed(1) + ' s captured', tune.writes + ' writes', tune.checkpoints + ' checkpoints', 'in ' + Math.round(m.ms) + ' ms'].map((t) => {
      const s = document.createElement('span'); s.className = 'tag'; s.textContent = t; return s;
    }));
    el.song.textContent = (tune.subsong + 1) + '/' + tune.songs;
    el.prevBtn.disabled = tune.subsong <= 0;
    el.nextBtn.disabled = tune.subsong >= tune.songs - 1;
    const chip = Number(el.chip.value);
    el.chip.replaceChildren(...Array.from({ length: tune.sids }, (_, i) => new Option('chip ' + (i + 1), String(i), false, i === chip)));
    el.playBtn.disabled = false;
    setStatus(tune.stopped ? 'Tune stopped early: ' + tune.stopped : '');
    state = { grains: new Uint32Array(0), count: 0, cursor: 0, started: 0, dropped: 0, load: 0, longest: -1, peak: 0 };
    overview = null; pending = null; peaks = null; outWave.fill(0); outPart = [0, 0, 0];
    tune.id = ++captures;
    view = { t0: 0, t1: Math.min(CLOSE, tune.seconds) };
    panned = false;
    // The tune's instruments, once for each capture of the tune.
    if (!alone) {
      el.source.replaceChildren(new Option('whole tune', '-1'));
      el.source.disabled = true;
      node.port.postMessage({ type: 'instruments' });
    }
    held.clear(); keysDown.clear(); midiHeld.clear();
    for (const key of pianoKeys.values()) key.classList.remove('down');
    // The song picked is kept with the file.
    if (!alone) keep();
    setPlaying(!quiet);
    quiet = false;
  } else if (m.type === 'instruments') {
    if (!m.count) { if (m.text) setStatus('No instruments found: ' + m.text); return; }
    const lines = m.text.split('\n').filter(Boolean);
    el.source.append(...lines.map((line, i) => {
      const [uses, root, name] = line.split('\t');
      roots[i] = root === '' ? null : Number(root);
      const note = root === '' ? '' : ', ' + NOTE_NAMES[root % 12] + (Math.floor(root / 12) - 1);
      return new Option((i + 1) + ': ' + (name || 'instrument') + note + ', ' + uses + ' notes', String(i));
    }));
    el.source.disabled = false;
  } else if (m.type === 'peaks') {
    peaks = m.peaks;
    // The strip's full height is the capture's loudest sample.
    peakTop = 1e-6;
    for (const x of peaks) if (Math.abs(x) > peakTop) peakTop = Math.abs(x);
  } else if (m.type === 'overview') {
    overview = m;
    if (pending && pending.id === m.id && pending.t0 === m.t0 && pending.t1 === m.t1) pending = null;
  } else if (m.type === 'state') {
    if (m.wave && m.wave.length) {
      for (let i = 0; i < m.wave.length; i += 2) {
        if (m.wave[i] < outPart[0]) outPart[0] = m.wave[i];
        if (m.wave[i + 1] > outPart[1]) outPart[1] = m.wave[i + 1];
        if (++outPart[2] < OUT_BLOCKS) continue;
        outWave.copyWithin(0, 2);
        outWave[2 * OUT - 2] = outPart[0];
        outWave[2 * OUT - 1] = outPart[1];
        outPart = [0, 0, 0];
      }
    }
    state = m;
    stateAt = performance.now();
    peakHold = Math.max(m.peak, peakHold * 0.9);
    loadHold = Math.max(m.load, loadHold * 0.97);
  } else if (m.type === 'stopped') {
    setPlaying(false);
    setStatus(m.text);
  }
}

// --- the picture ---------------------------------------------------------------------
//
// Above, the capture as a piano roll with its waveform under it, the cursor and the
// scatter round it. Below, a closer view round the cursor with a bar for each grain
// that sounds, and under them the last seconds of what comes out.

const g = el.map.getContext('2d');
const TOP = 0.6;          // the share of the height the capture takes
const FOLLOW = 0.35;       // where in the stretch shown a double click puts the cursor
const CLOSE = 4;           // seconds shown at first, and after a double click on all
const AXIS = 18;           // CSS pixels of the time axis
const G = 7;               // words for each grain, as the worklet sends them
const WAVE = 34;           // CSS pixels of the capture's waveform under the roll
let peaks = null, peakTop = 1;
// What comes out, the last seconds of it: a pair of lowest and highest sample for each
// block the worklet rendered, the newest last.
// A column is OUT_BLOCKS blocks, always the same ones, and is drawn one to a pixel: a
// picture that moves by whole columns does not shimmer.
const OUT = 2048, OUT_BLOCKS = 2;
const outWave = new Float32Array(2 * OUT);
let outPart = [0, 0, 0];    // the column being filled: lowest, highest, blocks in it
let outTop = 0.25;
// The voices' registers over the stretch shown, asked of the worklet when the stretch or
// the width changes: { bytes, count, t0, t1 }.
let overview = null, pending = null;
let view = { t0: 0, t1: 1 };   // the stretch of the capture shown, in seconds

function fit() {
  const dpr = window.devicePixelRatio || 1;
  const w = Math.max(100, Math.round(el.map.clientWidth * dpr)), h = Math.round(el.map.clientHeight * dpr);
  if (el.map.width !== w || el.map.height !== h) { el.map.width = w; el.map.height = h; }
  return dpr;
}

function colors() {
  const c = getComputedStyle(document.documentElement);
  const v = (n) => c.getPropertyValue(n).trim();
  return { voice: [v('--v1'), v('--v2'), v('--v3')], wave: v('--v1'), accent2: v('--accent-2'), accent: v('--accent'), muted: v('--muted'), border: v('--border'), text: v('--text'), panel: v('--panel-2') };
}

function tickStep(span, width) {
  const want = span / Math.max(2, width / 90);
  const p = Math.pow(10, Math.floor(Math.log10(want)));
  return [1, 2, 5, 10].map((m) => m * p).find((s) => s >= want);
}

function draw() {
  requestAnimationFrame(draw);
  const dpr = fit();
  const w = el.map.width, h = el.map.height, c = colors();
  const topH = Math.round(h * TOP), axis = AXIS * dpr, rollB = topH - WAVE * dpr;
  g.clearRect(0, 0, w, h);
  g.font = Math.round(10 * dpr) + 'px ' + getComputedStyle(document.documentElement).getPropertyValue('--mono');
  g.textBaseline = 'middle';
  if (!tune) return;
  // The reports come some thirty times a second: between two the picture runs on by
  // the clock, or it would move in steps.
  const lead = playing ? Math.min(0.1, (performance.now() - stateAt) / 1000) : 0;
  const cursor = Math.min(tune.seconds, state.cursor + (el.frozen.checked || dragging ? 0 : lead * Number(el.scan.value)));
  const span = view.t1 - view.t0;
  if (!dragging && !panned) {
    // The stretch shown moves only when it has to: a frozen cursor may sit anywhere
    // in it, a scanning one is kept out of its last part so that what comes is seen.
    // Not while the pointer holds the cursor: the picture would run from under it.
    // It moves a share of the way each frame, so a click far off glides and a scan
    // rides along. Not after the roll was dragged away from the cursor either, until
    // the cursor is moved by hand or the roll is dragged back over it.
    const still = el.frozen.checked || !playing || Number(el.scan.value) === 0;
    const low = view.t0 + span * 0.02, high = view.t0 + span * (still ? 0.98 : 0.7);
    const off = cursor < low ? cursor - low : cursor > high ? cursor - high : 0;
    if (off !== 0) {
      const step = Math.abs(off) > span ? off : off * 0.25;
      view.t0 = Math.max(0, Math.min(tune.seconds - span, view.t0 + step));
      view.t1 = view.t0 + span;
    }
  }
  const sx = (seconds) => (seconds - view.t0) / span * w;

  // The time axis.
  const step = tickStep(span, w / dpr);
  g.fillStyle = c.muted;
  g.textAlign = 'left';
  for (let t = Math.ceil(view.t0 / step) * step; t < view.t1; t += step) {
    const x = Math.round(sx(t));
    g.globalAlpha = 0.35;
    g.fillRect(x, 0, 1, topH);
    g.globalAlpha = 1;
    g.fillText(t.toFixed(step < 0.1 ? 2 : step < 1 ? 1 : 0) + 's', x + 4 * dpr, axis / 2);
  }
  // The capture as a piano roll: each voice's pitch where it sounds, on a logarithmic
  // scale of 8 octaves, strong while its gate is on.
  // Asked for a stretch three times as wide as the one shown, and again only when the
  // view comes near its end or the zoom changes: the view moves every frame.
  const have = pending || overview;
  const covers = have && have.id === tune.id && have.t0 <= Math.max(0, view.t0 - span * 0.2) && have.t1 >= Math.min(tune.seconds, view.t1 + span * 0.2) && have.t1 - have.t0 <= span * 3.6;
  if (!covers && node) {
    pending = { id: tune.id, t0: Math.max(0, view.t0 - span), t1: Math.min(tune.seconds, view.t1 + span) };
    node.port.postMessage({ type: 'overview', columns: Math.min(4096, 3 * w), ...pending });
  }
  if (overview) {
    // Drawn where its own stretch falls, so a zoom moves at once and sharpens after.
    const b = overview.bytes, n = overview.count, each = (overview.t1 - overview.t0) / n;
    const cw = Math.max(1, Math.ceil(each / span * w));
    for (let i = 0; i < n; i++) {
      const x = Math.floor(sx(overview.t0 + i * each));
      if (x + cw < 0 || x > w) continue;
      for (let voice = 0; voice < 3; voice++) {
        const freq = b[i * 12 + voice * 3] | b[i * 12 + voice * 3 + 1] << 8, ctrl = b[i * 12 + voice * 3 + 2];
        if (!freq || !(ctrl & 0xf0)) continue;
        const hz = freq * tune.clock / 16777216;
        const y = rollB - 5 * dpr - Math.max(0, Math.min(1, Math.log2(hz / 30) / 8)) * (rollB - axis - 10 * dpr);
        g.globalAlpha = ctrl & 1 ? 0.95 : 0.25;
        g.fillStyle = c.voice[voice];
        g.fillRect(x, Math.round(y) - dpr, cw, 3 * dpr);
      }
    }
    g.globalAlpha = 1;
  }
  // The capture's own sound, small, under the roll: the lowest and highest sample of
  // each column.
  if (peaks) {
    const n = peaks.length / 2, perSecond = n / tune.seconds, mid = (rollB + topH) / 2, amp = (topH - rollB) / 2 - dpr;
    g.fillStyle = c.muted;
    // Columns cut on a grid fixed in the capture, not on the screen: each holds the
    // same stretch while the view moves, so the picture slides and does not shimmer.
    const each = span / w * perSecond, first = Math.floor(view.t0 * perSecond / each);
    for (let k = first; (k * each / perSecond - view.t0) / span * w < w; k++) {
      const a = Math.max(0, Math.floor(k * each)), b = Math.min(n, Math.max(a + 1, Math.floor((k + 1) * each)));
      let low = 0, high = 0;
      for (let i = a; i < b; i++) { if (peaks[2 * i] < low) low = peaks[2 * i]; if (peaks[2 * i + 1] > high) high = peaks[2 * i + 1]; }
      const y0 = mid - high / peakTop * amp, y1 = mid - low / peakTop * amp;
      g.fillRect((k * each / perSecond - view.t0) / span * w, y0, 1.02, Math.max(1, y1 - y0));
    }
  }
  // The scatter round the cursor, and the cursor.
  const cx = sx(cursor), r = Number(el.scatter.value) / 1000 / span * w;
  g.fillStyle = c.wave;
  g.globalAlpha = 0.16;
  g.fillRect(cx - r, axis, 2 * r, topH - axis);
  g.globalAlpha = 0.6;
  g.fillRect(cx - r, axis, 1, topH - axis);
  g.fillRect(cx + r, axis, 1, topH - axis);
  g.globalAlpha = 1;
  g.fillStyle = c.text;
  g.fillRect(Math.round(cx) - dpr / 2, axis, Math.max(1, dpr), topH - axis);
  g.beginPath();
  g.moveTo(cx - 5 * dpr, axis); g.lineTo(cx + 5 * dpr, axis); g.lineTo(cx + 5 * dpr, axis + 6 * dpr); g.lineTo(cx, axis + 12 * dpr); g.lineTo(cx - 5 * dpr, axis + 6 * dpr);
  g.fill();
  g.fillStyle = c.border;
  g.fillRect(0, topH, w, 1);

  // The grains.
  const rate = ctx ? ctx.sampleRate : 48000;
  const paneTop = topH + 22 * dpr, paneH = h - paneTop - (WAVE + 4) * dpr;
  // The grains, in a closer view: the stretch round the cursor that grains can cover,
  // the cursor in the middle. A bar for each: where in the capture it started and how
  // far it has played, brighter the higher its window; its height is its place between
  // left (top) and right, with a little of its number so that those in one place part.
  const scatter = Number(el.scatter.value) / 1000;
  const reach = Math.max(0.5, (scatter + Number(el.length.value) / 1000) * 1.15);
  const zx = (seconds) => (seconds - cursor + reach) / (2 * reach) * w;
  const attack = Math.max(0.001, Math.min(0.999, Number(el.attack.value) / 100));
  g.fillStyle = c.muted;
  g.textAlign = 'left';
  g.fillText('GRAINS', 10 * dpr, topH + 12 * dpr);
  g.textAlign = 'right';
  g.fillText(state.count + ' active', w - 10 * dpr, topH + 12 * dpr);
  g.fillStyle = c.wave;
  g.globalAlpha = 0.12;
  g.fillRect(zx(cursor - scatter), paneTop, zx(cursor + scatter) - zx(cursor - scatter), paneH);
  g.globalAlpha = 1;
  g.fillStyle = c.text;
  g.fillRect(Math.round(w / 2), paneTop, Math.max(1, dpr), paneH);
  for (let i = 0; i < state.count; i++) {
    const start = state.grains[i * G], length = state.grains[i * G + 2], pan = state.grains[i * G + 4] / 65535, serial = state.grains[i * G + 6];
    const age = Math.min(length, state.grains[i * G + 1] + lead * rate);
    const x0 = zx(start / rate), x1 = zx((start + length) / rate), xa = zx((start + age) / rate);
    const y = paneTop + 6 * dpr + (pan * 0.7 + ((serial * 0.618033989) % 1) * 0.3) * (paneH - 12 * dpr);
    const t = age / Math.max(1, length);
    const win = t < attack ? 0.5 - 0.5 * Math.cos(Math.PI * t / attack) : 0.5 + 0.5 * Math.cos(Math.PI * (t - attack) / (1 - attack));
    g.fillStyle = c.accent2;
    g.globalAlpha = 0.25;
    g.fillRect(x0, y, Math.max(1, x1 - x0), 2 * dpr);
    g.globalAlpha = 0.35 + 0.65 * win;
    g.fillRect(x0, y - dpr, Math.max(1, xa - x0), 4 * dpr);
    g.fillStyle = c.text;
    g.fillRect(xa - dpr, y - 3 * dpr, 2 * dpr, 8 * dpr);
  }
  g.globalAlpha = 1;

  // What comes out, small, under the grains: the newest at the right. Its full height
  // is the loudest of what is shown, and no less than a quarter of full scale.
  let loudest = 0.25;
  for (let i = 0; i < outWave.length; i++) if (Math.abs(outWave[i]) > loudest) loudest = Math.abs(outWave[i]);
  outTop = loudest;
  const outMid = h - (WAVE / 2 + 2) * dpr, outAmp = WAVE / 2 * dpr - dpr;
  g.fillStyle = loudest > 1 ? c.wave : c.muted;
  const colW = Math.max(1, Math.round(dpr));
  for (let k = 0; k < OUT && (k + 1) * colW <= w; k++) {
    const i = OUT - 1 - k, low = outWave[2 * i], high = outWave[2 * i + 1];
    const y0 = outMid - high / outTop * outAmp, y1 = outMid - low / outTop * outAmp;
    g.fillRect(w - (k + 1) * colW, y0, colW, Math.max(1, y1 - y0));
  }

  const over = state.dropped > 0 || loadHold > 0.8 || peakHold > 1;
  const mm = Math.floor(state.cursor / 60), ss = (state.cursor % 60).toFixed(2).padStart(5, '0');
  // Every number at a width of its own, so that the line stands still as they change.
  const pad = (x, n) => String(x).padStart(n, ' ');
  const text = [
    mm + ':' + ss + ' of ' + tune.seconds.toFixed(1) + ' s',
    'grains ' + pad(state.count, 2) + '/' + pad(el.max.value, 2),
    'started ' + pad(state.started, 6),
    'dropped ' + pad(state.dropped, 4),
    'audio thread ' + pad(Math.round(state.load * 100), 3) + ' %' + (state.longest >= 0 ? ', longest block ' + pad(Math.round(state.longest * 100), 3) + ' %' : ''),
    'peak ' + peakHold.toFixed(2),
  ].join(' | ');
  if (statsLine.textContent !== text) statsLine.textContent = text;
  statsLine.className = over ? 'over' : '';
  if (statsLine.parentNode !== el.stats) el.stats.replaceChildren(statsLine);
}

// --- notes ---------------------------------------------------------------------------

// Semitones from the tune's own pitch for each key: the row from Z an octave under, the
// row from Q at it, sharps on the row above each. By position, whatever the layout.
const KEY_NOTES = {};
['KeyZ', 'KeyS', 'KeyX', 'KeyD', 'KeyC', 'KeyV', 'KeyG', 'KeyB', 'KeyH', 'KeyN', 'KeyJ', 'KeyM', 'Comma'].forEach((code, i) => { KEY_NOTES[code] = i - 12; });
['KeyQ', 'Digit2', 'KeyW', 'Digit3', 'KeyE', 'KeyR', 'Digit5', 'KeyT', 'Digit6', 'KeyY', 'Digit7', 'KeyU', 'KeyI'].forEach((code, i) => { KEY_NOTES[code] = i; });
const KEY_LABELS = { '-12': 'Z', '-10': 'X', '-8': 'C', '-7': 'V', '-5': 'B', '-3': 'N', '-1': 'M', 0: 'Q', 2: 'W', 4: 'E', 5: 'R', 7: 'T', 9: 'Y', 11: 'U', 12: 'I' };
let roots = [];           // the MIDI note each instrument of the tune is captured at
const held = new Map();   // semitone -> how many sources hold it (a key, a pointer, MIDI)
const pianoKeys = new Map();

// A key is the note itself, Q middle C (MIDI 60), as a MIDI keyboard has it. Over an
// instrument that is an interval from the note it was captured at; over a tune, which
// has no one pitch, the engine moves a voice of each grain onto the note (absolute).
// That last is a choice ("one voice on the note"); without it a key over a tune is an
// interval, Q the tune's own pitch, and moves all three voices together.
const absolute = () => !(tune && tune.root != null) && el.abs.checked;
function noteCents(semitone) {
  if (tune && tune.root != null) return (60 + semitone - tune.root) * 100;
  return (absolute() ? 60 + semitone : semitone) * 100;
}

function note(semitone, on, level = 1) {
  if (!el.keys.checked || !node) return;
  const count = (held.get(semitone) || 0) + (on ? 1 : -1);
  if (count <= 0) held.delete(semitone); else held.set(semitone, count);
  if (on && count === 1) node.port.postMessage({ type: 'note', on: true, id: semitone + 1000, cents: noteCents(semitone), absolute: absolute(), level });
  if (!on && count === 0) node.port.postMessage({ type: 'note', on: false, id: semitone + 1000 });
  const key = pianoKeys.get(semitone);
  if (key) key.classList.toggle('down', held.has(semitone));
}

function releaseAll() {
  for (const semitone of [...held.keys()]) { held.set(semitone, 1); note(semitone, false); }
  keysDown.clear(); midiHeld.clear();
  for (const key of pianoKeys.values()) delete key.dataset.on;
}

for (let s = -12; s <= 12; s++) {
  const b = document.createElement('button');
  b.className = ([1, 3, 6, 8, 10].includes(((s % 12) + 12) % 12) ? 'black' : 'white') + (s === 0 ? ' root' : '');
  b.textContent = KEY_LABELS[s] || '';
  b.tabIndex = -1;
  b.addEventListener('pointerdown', (e) => { e.preventDefault(); b.setPointerCapture(e.pointerId); if (!b.dataset.on) { b.dataset.on = '1'; note(s, true); } });
  const up = () => { if (b.dataset.on) { delete b.dataset.on; note(s, false); } };
  b.addEventListener('pointerup', up);
  b.addEventListener('pointercancel', up);
  pianoKeys.set(s, b);
  el.piano.append(b);
}

let midi = null;
function keysMode() {
  const on = el.keys.checked;
  el.piano.hidden = !on;
  if (!on) { for (const semitone of [...held.keys()]) { const key = pianoKeys.get(semitone); if (key) key.classList.remove('down'); if (node) node.port.postMessage({ type: 'note', on: false, id: semitone + 1000 }); } held.clear(); }
  if (node) node.port.postMessage({ type: 'gated', on });
  // A MIDI keyboard, where the browser has one to give: middle C is the tune's own
  // pitch, or over an instrument itself (noteCents).
  if (on && !midi && navigator.requestMIDIAccess) {
    midi = navigator.requestMIDIAccess().then((access) => {
      const listen = () => { for (const input of access.inputs.values()) input.onmidimessage = onMidi; };
      listen();
      access.onstatechange = listen;
    }).catch(() => {});
  }
}

const midiHeld = new Set();
function onMidi(e) {
  const [status, key, velocity] = e.data;
  const kind = status & 0xf0;
  if (kind === 0x90 && velocity > 0) { if (!midiHeld.has(key)) { midiHeld.add(key); note(key - 60, true, velocity / 127); } }
  else if (kind === 0x80 || kind === 0x90) { if (midiHeld.delete(key)) note(key - 60, false); }
}

// --- the controls --------------------------------------------------------------------

// The file last opened is kept in the browser's own storage, so that a reload brings it
// back. It stays on this machine. A file too large for the storage is just not kept.
const KEPT = 'undead-sid.grains.file';
function keep() {
  try {
    let binary = '';
    for (const b of new Uint8Array(fileBytes)) binary += String.fromCharCode(b);
    localStorage.setItem(KEPT, JSON.stringify({ name: fileName, subsong, bytes: btoa(binary) }));
  } catch (err) { /* no storage, or no room: nothing is kept */ }
}

async function restore() {
  let kept = null;
  try { kept = JSON.parse(localStorage.getItem(KEPT)); } catch (err) { return; }
  if (!kept || typeof kept.bytes !== 'string') return;
  const binary = atob(kept.bytes), bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  fileBytes = bytes.buffer; fileName = String(kept.name || 'tune'); subsong = Number.isInteger(kept.subsong) ? kept.subsong : -1;
  // No sound may start before a click: captured and left ready to play.
  quiet = true;
  await capture();
}

async function open(bytes, name) {
  fileBytes = bytes; fileName = name; subsong = -1;
  quiet = false;
  el.chip.value = '0';
  await capture();
}

el.file.addEventListener('change', async () => {
  const f = el.file.files[0];
  if (f) open(await f.arrayBuffer(), f.name);
});
for (const b of document.querySelectorAll('.demo')) {
  b.addEventListener('click', async () => {
    const path = b.dataset.tune;
    const r = await fetch(path + '?v=' + BUILD);
    if (!r.ok) { setStatus('File not found: ' + path); return; }
    open(await r.arrayBuffer(), path.split('/').pop());
  });
}
el.player.addEventListener('dragover', (e) => { e.preventDefault(); el.player.classList.add('drag'); });
el.player.addEventListener('dragleave', () => el.player.classList.remove('drag'));
el.player.addEventListener('drop', async (e) => {
  e.preventDefault();
  el.player.classList.remove('drag');
  const f = e.dataTransfer.files[0];
  if (f) open(await f.arrayBuffer(), f.name);
});

el.playBtn.addEventListener('click', () => setPlaying(!playing));
el.prevBtn.addEventListener('click', () => { subsong = Math.max(0, subsong - 1); capture(); });
el.nextBtn.addEventListener('click', () => { subsong += 1; capture(); });
for (const id of ['model', 'chip', 'clock']) el[id].addEventListener('change', capture);
el.seconds.addEventListener('change', capture);
el.source.addEventListener('change', captureInstrument);
el.note.addEventListener('change', () => { if (Number(el.source.value) >= 0) captureInstrument(); });
el.vol.addEventListener('input', () => { if (gain) gain.gain.value = el.vol.value / 100; });
for (const id in SLIDERS) el[id].addEventListener('input', send);
el.frozen.addEventListener('change', send);
el.auto.addEventListener('change', send);
el.skip.addEventListener('change', send);
el.hold.addEventListener('change', send);
// Notes held are of the kind they were pressed as: let them go.
el.abs.addEventListener('change', () => { releaseAll(); keepSettings(); });
for (const id of ['voices', 'place', 'filter', 'fmode']) el[id].addEventListener('change', send);
el.keys.addEventListener('change', keysMode);
window.addEventListener('blur', releaseAll);

for (const b of document.querySelectorAll('[data-preset]')) {
  b.addEventListener('click', () => {
    const p = PRESETS[b.dataset.preset];
    for (const id of ['length', 'density', 'scatter', 'pitch', 'detune', 'cutoff']) el[id].value = p[id];
    // The first presets say nothing of these and leave them as they are.
    for (const id of ['spread', 'attack', 'jitter']) if (id in p) el[id].value = p[id];
    el.frozen.checked = p.frozen;
    // The cursor stays where it is: the settings change under what plays.
    send();
  });
}

let dragging = false;
let panned = false;        // the roll was dragged off the cursor: it stays where it was put
let press = null;          // where the pointer went down, and the stretch shown then
const seekAt = (e) => {
  const box = el.map.getBoundingClientRect();
  if (tune) seek(view.t0 + (e.clientX - box.left) / box.width * (view.t1 - view.t0));
};
// The cursor is moved in the roll only: the grains under it have a time scale of their own.
// A click puts the cursor there; a drag moves the roll under the pointer; with shift
// held the drag moves the cursor, as a click all along it.
el.map.addEventListener('pointerdown', (e) => {
  if (!tune || e.button !== 0 || e.clientY - el.map.getBoundingClientRect().top > el.map.clientHeight * TOP) return;
  dragging = true;
  press = { x: e.clientX, t0: view.t0, moved: false, scrub: e.shiftKey };
  el.map.setPointerCapture(e.pointerId);
  if (press.scrub) { panned = false; seekAt(e); }
});
el.map.addEventListener('pointermove', (e) => {
  if (!dragging || !press) return;
  if (press.scrub) { seekAt(e); return; }
  const dx = e.clientX - press.x;
  if (!press.moved && Math.abs(dx) < 4) return;
  press.moved = true;
  const span = view.t1 - view.t0;
  const t0 = Math.max(0, Math.min(tune.seconds - span, press.t0 - dx / el.map.getBoundingClientRect().width * span));
  view = { t0, t1: t0 + span };
  // Free of the cursor only while the cursor is outside what is shown.
  panned = state.cursor < t0 || state.cursor > t0 + span;
});
el.map.addEventListener('pointerup', (e) => {
  if (dragging && press && !press.moved && !press.scrub) { panned = false; seekAt(e); }
  dragging = false; press = null;
});
el.map.addEventListener('pointercancel', () => { dragging = false; press = null; });
// The wheel zooms the capture round the cursor.
el.map.addEventListener('wheel', (e) => {
  if (!tune) return;
  e.preventDefault();
  const span = Math.max(Math.min(0.2, tune.seconds), Math.min(tune.seconds, (view.t1 - view.t0) * Math.pow(1.0015, e.deltaY)));
  // Round the cursor, which stays where it is on the screen.
  const where = Math.max(0, Math.min(1, (state.cursor - view.t0) / (view.t1 - view.t0)));
  const t0 = Math.max(0, Math.min(tune.seconds - span, state.cursor - span * where));
  view = { t0, t1: t0 + span };
  panned = false;
}, { passive: false });
// A double click goes between all of the capture and the close view.
el.map.addEventListener('dblclick', () => {
  if (!tune) return;
  const span = view.t1 - view.t0 < tune.seconds * 0.99 ? tune.seconds : Math.min(CLOSE, tune.seconds);
  const t0 = Math.max(0, Math.min(tune.seconds - span, state.cursor - span * FOLLOW));
  view = { t0, t1: t0 + span };
  panned = false;
});

// With notes from keys on, the note keys are taken from the whole window, whatever has
// the focus (a slider just moved, the file's chip list), before that control sees them.
window.addEventListener('keydown', (e) => {
  if (e.metaKey || e.ctrlKey || e.altKey) return;
  // A field that is typed in keeps its keys: the note keys include digits.
  const typing = e.target.matches('input[type=number], input[type=text]');
  if (el.keys.checked && !typing && e.code in KEY_NOTES) {
    e.preventDefault();
    e.stopPropagation();
    if (!e.repeat && !keysDown.has(e.code)) { keysDown.add(e.code); note(KEY_NOTES[e.code], true); }
    return;
  }
  if (typing || e.target.matches('select')) return;
  // A button with the focus takes the space bar itself.
  if (e.key === ' ' && e.target.matches('button')) return;
  if (e.key === ' ') { e.preventDefault(); if (tune) setPlaying(!playing); }
  else if (e.key === 'f') { el.frozen.checked = !el.frozen.checked; send(); }
  else if (e.key === 'k') { el.keys.checked = !el.keys.checked; keysMode(); }
}, true);
const keysDown = new Set();
window.addEventListener('keyup', (e) => {
  if (keysDown.delete(e.code)) { e.preventDefault(); e.stopPropagation(); note(KEY_NOTES[e.code], false); }
}, true);

// A reload can bring the boxes back ticked as they were left: the page follows them.
el.piano.hidden = !el.keys.checked;
restoreSettings();
send();
requestAnimationFrame(draw);
restore();
