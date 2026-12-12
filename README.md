# undead-sid

A clean-room MOS 6581/8580 (SID) chip model and a PSID/RSID tune player, in Rust with no
external dependencies. It plays `.sid` files from the High Voltage SID Collection by
running the tune's own 6502 code on our CPU core and rendering the register writes through
our chip model.

The chip model is implemented from the datasheet and published die-level reverse-engineering
literature, and validated against real-hardware recordings (SOASC). No existing SID emulator
was read, run, or used as a test oracle.

[![The browser player with Cybernoid II loaded: oscilloscope, piano roll of the three voices, and the filter state](docs/player.png)](https://wistrand.github.io/undead-sid/)

## Quick start

```bash
cargo build --release
./target/release/sid2wav tune.sid out.wav --secs 60 --model 6581
./target/release/sid2wav --help
./target/release/sidterm tune.sid     # play in the terminal, with a piano roll
```

`sidterm` sends audio to `aplay`, `pw-cat`, `paplay` or `ffplay`, whichever is installed.
Keys: space pause, left/right song, `c` chip, `+`/`-` volume, `q` quit. Set `NO_COLOR` to turn colour off.

## In the browser

`docs/` is a static site that plays `.sid` files with the same code compiled to WebAssembly.
It is published at <https://wistrand.github.io/undead-sid/>. To run it locally:

```bash
./scripts/build-web.sh     # needs: rustup target add wasm32-unknown-unknown
node scripts/serve.mjs     # then open http://127.0.0.1:8000/
```

## Crates

All in `crates/`.

| Crate        | What it is                                                        |
|--------------|-------------------------------------------------------------------|
| `sid-core`   | the chip: oscillators, envelopes, filter, output path, resampler  |
| `mos6502`    | NMOS 6502 CPU core                                                |
| `sid-player` | PSID/RSID hosts, patch extraction, `sid2wav`, `sidterm`           |
| `sid-web`    | the WebAssembly build behind the `docs/` site                     |
| `specmetric` | spectral distance metric used to compare renders with recordings  |

## Validation against real hardware

```bash
./scripts/fetch-soasc.sh      # downloads recordings and .sid files into .soasc/ (several GB)
./scripts/soasc-harness.sh    # needs ffmpeg; scores the model against the recordings
./scripts/fetch-dormann.sh    # 6502 functional test suite (GPL-3.0 test data, not vendored)
```

## License

Apache License 2.0. See [LICENSE](LICENSE).

The tunes, recordings and test data that the scripts fetch are not part of this repository
and have their own terms.
