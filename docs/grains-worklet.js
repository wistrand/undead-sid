// Audio thread of the grain lab: owns the wasm engine (crates/sid-grains-web). The main
// thread sends the compiled module, a tune's file and the settings; this pulls stereo
// samples in process() and reports the grains that sound for the display.
const GRAIN_WORDS = 7;
const REPORT_BLOCKS = 12;   // about 30 reports a second at 48 kHz
// performance is missing from some AudioWorkletGlobalScopes; Date has whole milliseconds,
// which still averages to the load over many blocks, but gives no longest block.
const fine = typeof performance !== 'undefined' && typeof performance.now === 'function';
const now = fine ? () => performance.now() : () => Date.now();

class GrainProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    this.module = null;
    this.x = null;
    this.playing = false;
    // Kept across loads and sent to each new instance.
    this.settings = null;
    this.max = 24;
    this.gated = false;
    this.blocks = 0;
    this.spent = 0;
    this.longest = 0;
    this.peak = 0;
    // The output's lowest and highest sample of each block since the last report.
    this.wave = new Float32Array(2 * REPORT_BLOCKS);
    this.port.onmessage = (e) => this.onMessage(e.data);
  }

  text() {
    const x = this.x;
    const bytes = new Uint8Array(x.memory.buffer, x.gr_text_ptr(), x.gr_text_len());
    // TextDecoder is not available in every AudioWorkletGlobalScope; the text is short.
    let s = '';
    for (let i = 0; i < bytes.length; ) {
      const b = bytes[i++];
      if (b < 0x80) s += String.fromCharCode(b);
      else if (b < 0xe0) s += String.fromCharCode(((b & 0x1f) << 6) | (bytes[i++] & 0x3f));
      else { s += String.fromCharCode(((b & 0x0f) << 12) | ((bytes[i] & 0x3f) << 6) | (bytes[i + 1] & 0x3f)); i += 2; }
    }
    return s;
  }

  apply() {
    const s = this.settings;
    if (!this.x || !s) return;
    this.x.gr_set(s.frozen ? 1 : 0, s.scan, s.length, s.density, s.scatter, s.pitch, s.detune, s.cutoff, s.spread, s.level, s.attack, s.jitter, s.seekSound ? 1 : 0);
    this.x.gr_bus(s.bus ? 1 : 0, s.follow ? 1 : 0, s.busCutoff | 0, s.busResonance | 0, s.busMode | 0, s.drive);
    this.x.gr_change(s.voices | 0, s.pulse, s.pulseScatter, s.hold ? 1 : 0);
    this.x.gr_wide(s.place | 0, s.twin, s.split);
    this.x.gr_max_grains(this.max);
    this.x.gr_gated(this.gated ? 1 : 0);
  }

  onMessage(m) {
    if (m.type === 'wasm') {
      this.module = new WebAssembly.Module(m.bytes);
      this.port.postMessage({ type: 'ready' });
    } else if (m.type === 'load') {
      this.playing = false;
      try {
        // A fresh instance for each capture: a trapped instance is never reused, and
        // the memory of the capture before goes with its instance.
        this.x = new WebAssembly.Instance(this.module, {}).exports;
        const file = new Uint8Array(m.bytes);
        // Checked here: a longer file would be written over what lies after the buffer.
        if (file.length > this.x.gr_in_cap()) {
          this.x = null;
          this.port.postMessage({ type: 'loaded', ok: false, text: 'the file is too large to be a tune (' + file.length + ' bytes)' });
          return;
        }
        new Uint8Array(this.x.memory.buffer, this.x.gr_in_ptr(), file.length).set(file);
        const began = now();
        const ok = this.x.gr_load(file.length, m.subsong, m.model, sampleRate, m.clock | 0, m.chip | 0, m.seconds, m.pool);
        const text = this.text();
        if (!ok) this.x = null;
        this.apply();
        this.port.postMessage({ type: 'loaded', ok: !!ok, text, ms: now() - began });
        if (ok) this.peaks();
      } catch (err) {
        this.x = null;
        this.port.postMessage({ type: 'loaded', ok: false, text: 'the capture stopped: ' + err.message });
      }
    } else if (m.type === 'instruments') {
      if (!this.x) return;
      try {
        const began = now();
        const count = this.x.gr_instruments();
        this.port.postMessage({ type: 'instruments', count, text: this.text(), ms: now() - began });
      } catch (err) {
        this.port.postMessage({ type: 'instruments', count: 0, text: 'the extraction stopped: ' + err.message, ms: 0 });
      }
    } else if (m.type === 'instrument') {
      if (!this.x) return;
      this.playing = false;
      try {
        const began = now();
        const ok = this.x.gr_load_instrument(m.index, m.midi, m.seconds);
        const text = this.text();
        this.apply();
        // A failure leaves the capture before in place.
        this.port.postMessage({ type: 'loaded', ok: !!ok, text, ms: now() - began, instrument: m.index, kept: !ok });
        if (ok) this.peaks();
      } catch (err) {
        this.x = null;
        this.port.postMessage({ type: 'loaded', ok: false, text: 'the capture stopped: ' + err.message });
      }
    } else if (m.type === 'overview') {
      if (!this.x) return;
      const count = this.x.gr_overview(m.columns, m.t0, m.t1);
      const bytes = new Uint8Array(this.x.memory.buffer, this.x.gr_overview_ptr(), count * 12).slice();
      this.port.postMessage({ type: 'overview', bytes, count, id: m.id, t0: m.t0, t1: m.t1 }, [bytes.buffer]);
    } else if (m.type === 'play') {
      this.playing = !!this.x && m.on;
    } else if (m.type === 'set') {
      this.settings = m.settings;
      this.max = m.max;
      this.apply();
    } else if (m.type === 'gated') {
      this.gated = m.on;
      if (this.x) this.x.gr_gated(m.on ? 1 : 0);
    } else if (m.type === 'note') {
      // A note held over a new capture is gone with the instance before.
      if (!this.x) return;
      if (m.on && m.absolute) this.x.gr_note_at(m.id, m.cents, m.level);
      else if (m.on) this.x.gr_note_on(m.id, m.cents, m.level);
      else this.x.gr_note_off(m.id);
    } else if (m.type === 'seek') {
      if (this.x) { this.x.gr_seek(m.seconds); this.report(); }
    }
  }

  // The capture's own sound, once for each capture: pairs of lowest and highest sample.
  peaks() {
    const x = this.x;
    const peaks = new Float32Array(x.memory.buffer, x.gr_peaks_ptr(), x.gr_peaks() * 2).slice();
    this.port.postMessage({ type: 'peaks', peaks }, [peaks.buffer]);
  }

  report() {
    const x = this.x;
    const count = x.gr_grains();
    const grains = new Uint32Array(x.memory.buffer, x.gr_grains_ptr(), count * GRAIN_WORDS).slice();
    const block = 128 / sampleRate * 1000;
    this.port.postMessage({
      type: 'state', grains, count, wave: this.wave.slice(0, 2 * this.blocks), cursor: x.gr_cursor(), started: x.gr_started(), dropped: x.gr_dropped(),
      load: this.blocks ? this.spent / (this.blocks * block) : 0, longest: fine ? this.longest / block : -1, peak: this.peak,
    }, [grains.buffer]);
    this.blocks = 0; this.spent = 0; this.longest = 0; this.peak = 0;
  }

  process(inputs, outputs) {
    const out = outputs[0];
    const n = out[0].length;
    if (!this.playing || !this.x) return true;
    const x = this.x;
    const began = now();
    try {
      x.gr_render(n);
    } catch (err) {
      this.x = null;
      this.playing = false;
      this.port.postMessage({ type: 'stopped', text: 'the engine stopped: ' + err.message });
      return true;
    }
    const took = now() - began;
    this.spent += took;
    if (took > this.longest) this.longest = took;
    // Samples go out as the engine made them. Volume is a GainNode on the main thread.
    const left = new Float32Array(x.memory.buffer, x.gr_left_ptr(), n);
    const right = new Float32Array(x.memory.buffer, x.gr_right_ptr(), n);
    out[0].set(left);
    if (out.length > 1) out[1].set(right);
    // Read for the meter only.
    let low = 0, high = 0;
    for (let i = 0; i < n; i++) {
      const a = Math.abs(left[i]), b = Math.abs(right[i]);
      if (a > this.peak) this.peak = a;
      if (b > this.peak) this.peak = b;
      const both = (left[i] + right[i]) / 2;
      if (both < low) low = both;
      if (both > high) high = both;
    }
    this.wave[2 * this.blocks] = low;
    this.wave[2 * this.blocks + 1] = high;
    if (++this.blocks >= REPORT_BLOCKS) this.report();
    return true;
  }
}

registerProcessor('grain-processor', GrainProcessor);
