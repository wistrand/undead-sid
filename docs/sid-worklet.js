// Audio thread: owns the wasm player. The main thread sends the compiled module and .sid
// files; this pulls samples in process() and reports the register state for display.
const FRAME_BYTES = 37;

class SidProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    this.module = null;
    this.x = null;          // wasm exports of the current instance
    this.playing = false;
    this.samples = 0;
    this.port.onmessage = (e) => this.onMessage(e.data);
  }

  text() {
    const x = this.x;
    const bytes = new Uint8Array(x.memory.buffer, x.web_text_ptr(), x.web_text_len());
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

  onMessage(m) {
    if (m.type === 'wasm') {
      this.module = new WebAssembly.Module(m.bytes);
      this.port.postMessage({ type: 'ready' });
    } else if (m.type === 'load') {
      this.playing = false;
      this.samples = 0;
      try {
        // A fresh instance per tune: a trapped instance is never reused.
        this.x = new WebAssembly.Instance(this.module, {}).exports;
        const sid = new Uint8Array(m.bytes);
        new Uint8Array(this.x.memory.buffer, this.x.web_in_ptr(), sid.length).set(sid);
        const ok = this.x.web_load(sid.length, m.subsong, m.model, sampleRate, m.clock | 0);
        this.port.postMessage({ type: 'loaded', ok: !!ok, text: this.text() });
        this.playing = !!ok && m.play;
      } catch (err) {
        this.x = null;
        this.port.postMessage({ type: 'loaded', ok: false, text: 'the tune host stopped while loading: ' + err.message });
      }
    } else if (m.type === 'play') {
      this.playing = !!this.x && m.on;
    }
  }

  stop(reason) {
    this.playing = false;
    this.port.postMessage({ type: 'stopped', text: reason });
  }

  process(inputs, outputs) {
    const out = outputs[0];
    const n = out[0].length;
    if (!this.playing || !this.x) return true;
    const x = this.x;
    let got = 0;
    try {
      got = x.web_render(n);
    } catch (err) {
      // A trap is a bug in the tune host: what a tune does wrong comes back as text, below.
      this.x = null;
      this.stop('the tune host stopped: ' + err.message);
      return true;
    }
    if (got < n) {
      this.stop(this.text());
      return true;
    }
    // Samples go out as the chip produced them. Volume is a GainNode on the main thread.
    const buf = new Float32Array(x.memory.buffer, x.web_out_ptr(), n);
    for (let c = 0; c < out.length; c++) out[c].set(buf);
    this.samples += n;
    // One snapshot per call of the tune's play routine, FRAME_BYTES each (layout in
    // crates/sid-web/src/lib.rs). Posted only when the
    // tune's code ran during this block, so the display steps exactly when the music does.
    const count = x.web_frames_take();
    if (count > 0) {
      const frames = new Uint8Array(x.memory.buffer, x.web_frames_ptr(), count * FRAME_BYTES).slice();
      // at: the audio clock at the END of this block, which is the moment `seconds` of the
      // tune have been played out, so the display can run on the audio clock between
      // messages.
      this.port.postMessage({ type: 'frames', frames, count, seconds: this.samples / sampleRate, at: currentTime + n / sampleRate }, [frames.buffer]);
    }
    return true;
  }
}

registerProcessor('sid-processor', SidProcessor);
