// The wasm32 half of the native-against-wasm check (scripts/verify-wasm.sh). Reads the
// cases that `core_probe parity writes` prints, plays each through the `ev_*` ABI of
// crates/sid-core/sid_core.wasm and prints one hash a case, in the form `core_probe
// parity` prints its own. The loop is the one in `parity` in
// crates/sid-core/examples/core_probe.rs: change the two together.
//
// Usage: node scripts/wasm-parity.mjs sid_core.wasm cases.txt
import { readFileSync } from 'node:fs';

const [, , wasmPath, casesPath] = process.argv;
if (!wasmPath || !casesPath) {
  console.error('usage: node scripts/wasm-parity.mjs sid_core.wasm cases.txt');
  process.exit(2);
}
const { instance } = await WebAssembly.instantiate(readFileSync(wasmPath), {});
const x = instance.exports;
const BLOCK = 173;
const MASK = (1n << 64n) - 1n;
const PRIME = 0x100000001B3n;

function play(c) {
  x.ev_reset(c.arg, c.rate);
  const write = ([cycle, addr, val]) => x.ev_write(Math.floor(cycle / 2 ** 32), cycle % 2 ** 32, addr, val);
  c.writes.forEach(write);
  let h = 0xCBF29CE484222325n;
  const eat = (bytes) => { for (const b of bytes) h = ((h ^ BigInt(b)) * PRIME) & MASK; };
  let blob = new Uint8Array(0);
  for (let n = 0; n < c.blocks; n++) {
    if (x.ev_process(BLOCK) !== BLOCK) throw new Error('ev_process');
    eat(new Uint8Array(x.memory.buffer, x.ev_out_ptr(), BLOCK * 4));
    if (n % 50 === 7) {
      const len = x.ev_state_save();
      if (!len) throw new Error('ev_state_save');
      blob = new Uint8Array(x.memory.buffer, x.ev_state_ptr(), len).slice();
      eat(blob);
    }
    if (c.restore && n === 400) {
      new Uint8Array(x.memory.buffer, x.ev_state_ptr(), blob.length).set(blob);
      if (!x.ev_state_load(blob.length)) throw new Error('ev_state_load');
      const at = Number(new DataView(blob.buffer).getBigUint64(1, true));
      c.writes.filter((w) => w[0] >= at).forEach(write);
    }
  }
  console.log(c.label + ': ' + h.toString(16).padStart(16, '0'));
}

let cur = null;
for (const line of readFileSync(casesPath, 'utf8').split('\n')) {
  if (line.startsWith('case ')) {
    if (cur) play(cur);
    const [, arg, rate, blocks, restore, ...label] = line.split(' ');
    cur = { arg: +arg, rate: +rate, blocks: +blocks, restore: restore === '1', label: label.join(' '), writes: [] };
  } else if (line) {
    cur.writes.push(line.split(' ').map(Number));
  }
}
if (cur) play(cur);
