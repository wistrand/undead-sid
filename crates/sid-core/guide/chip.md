# The SID chip, as this model has it

How the MOS 6581 and 8580 behave, part by part, and what the chip model in `sid-core`
does of each. Written for a reader who explains it to someone else. The second part,
`techniques`, says what people do with these behaviors.

Every statement has one of these behind it:

- **published**: the datasheet, or the published analyses of the chip's die.
- **measured**: read off a recording of a real chip. The recordings are from SOASC=
  (Stone Oakvalley's Authentic SID Collection): one 6581 (a MOS6581R4) and one 8580
  (a CSG8580R5), and for a few tunes a second 6581 (an R3).
- **fitted**: a number chosen so that the model comes close to those recordings.
- **provisional**: a stand-in, not checked against a chip.
- **not modeled**: the real chip does it and the model does not.

"The 6581" below means that one R4 chip. Two 6581s can differ a good deal, most of all
in the filter. No other emulator was read or run to make the model, so nothing here is
"what emulators do".

## Reading the examples

An example is a list of register writes, each at a chip cycle. Cycle 0 is a chip just
switched on: every register 0, every envelope at 0. The clock is the PAL machine's,
985248 cycles a second; a video frame, the beat most music is played on, is 19656
cycles (about 20 ms). Registers are given by address, values in hexadecimal.

Every example here is run by a test against the model (`tests/guide.rs` in
`sid-core`), and "Look for" says what that test finds. They are the model's results.
Where the model is known to differ from the chip, the text says so.

## The registers

| Voice 1      | Voice 2      | Voice 3      | What                                         |
|--------------|--------------|--------------|----------------------------------------------|
| $D400, $D401 | $D407, $D408 | $D40E, $D40F | frequency, 16 bits, low byte first           |
| $D402, $D403 | $D409, $D40A | $D410, $D411 | pulse width, 12 bits, low byte first         |
| $D404        | $D40B        | $D412        | control: see below                           |
| $D405        | $D40C        | $D413        | attack (high four bits), decay (low four)    |
| $D406        | $D40D        | $D414        | sustain (high four bits), release (low four) |

Control register bits: $01 gate, $02 sync, $04 ring modulation, $08 test, $10 triangle,
$20 sawtooth, $40 pulse, $80 noise.

| Address      | What                                                                                                    |
|--------------|---------------------------------------------------------------------------------------------------------|
| $D415        | filter cutoff, low 3 bits                                                                               |
| $D416        | filter cutoff, high 8 bits                                                                              |
| $D417        | resonance (high four bits); $01, $02, $04 send voice 1, 2, 3 through the filter; $08 the external input |
| $D418        | volume (low four bits); $10 low-pass, $20 band-pass, $40 high-pass; $80 voice 3 off                     |
| $D419, $D41A | the two paddle inputs (read only)                                                                       |
| $D41B        | OSC3: voice 3's waveform, top 8 bits (read only)                                                        |
| $D41C        | ENV3: voice 3's envelope level (read only)                                                              |

All others are write only.

## The oscillator

Each voice has a 24-bit counter, the accumulator. In every cycle the frequency register
is added to it, and it wraps at the top. So the pitch is

    frequency in Hz = register × clock / 16777216

which on a PAL machine is 0.0587 Hz for each step, 3848 Hz at the most. The same
register sounds about 65 cents higher on an NTSC machine, whose clock is faster.

The waveforms are read off the accumulator's top bits, as a 12-bit number:

- **Sawtooth**: the top 12 bits as they are. Rises, then drops.
- **Triangle**: the next 11 bits, turned round when the top bit is set. It has half
  the sawtooth's steps and no sharp edge, so it is soft and quieter in its overtones.
- **Pulse**: high while the top 12 bits are at or above the pulse width register, low
  below it. See "Pulse width".
- **Noise**: not read off the accumulator. See "Noise".

The oscillator runs whether or not the voice is heard. The envelope only scales what
comes out; gate off does not stop the counter.

- Why: published (datasheet for the registers, die analyses for the bit widths).
- Model: yes, bit for bit.
- Chips: the same on both.

**Example `pitch`** (either chip)

| cycle | register | value | what                   |
|-------|----------|-------|------------------------|
| 0     | $D418    | $0F   | volume 15              |
| 0     | $D405    | $00   | attack 0, decay 0      |
| 0     | $D406    | $F0   | sustain 15             |
| 0     | $D400    | $67   | frequency $1167 = 4455 |
| 0     | $D401    | $11   |                        |
| 0     | $D404    | $21   | sawtooth, gate on      |

Look for: a sawtooth that drops 261 times in the first second: 4455 × 985248 / 16777216 = 261.6 Hz, middle C.

### Pulse width

The pulse is low while the accumulator's top 12 bits are below the pulse width, high
from there on. So the high part is 1 - width / 4096 of the period: $800 is a square
wave, $400 is high three quarters of the time, $C00 one quarter. Those two sound the
same; what is heard is how far the wave is from square. Width 0 is high all the time:
a steady level, which the output's coupling removes, so the voice is silent. $FFF is
high for 1 / 4096 of the period: nearly silent, thin.

- Why: published. Which way round the comparison goes was settled by measurement: a
  tune (Kentilla) plays pulse + triangle at width 0 and is heard on the recording,
  which needs width 0 to be high.
- Model: yes.
- Chips: the same on both.

**Example `pulse-width`** (either chip)

| cycle | register | value | what             |
|-------|----------|-------|------------------|
| 0     | $D418    | $0F   | volume 15        |
| 0     | $D402    | $00   | pulse width $400 |
| 0     | $D403    | $04   |                  |
| 0     | $D406    | $F0   | sustain 15       |
| 0     | $D400    | $67   | frequency $1167  |
| 0     | $D401    | $11   |                  |
| 0     | $D404    | $41   | pulse, gate on   |

Look for: the wave is high for 75 % of each period. With $D403 = $00 the width is 0: the voice stays at one level and the output falls silent.

### Noise

A 23-bit shift register. It is moved one place each time bit 19 of the accumulator
goes from 0 to 1, which is 16 times in an oscillator period, and the new bit is two of
its bits combined (bit 22 and bit 17). Eight of its bits make the output. So the
frequency register sets how fast new values come: at $1167, 4186 a second. Low
frequencies give a rumble of separate steps, high ones a hiss. The sequence is always
the same, and repeats after 8388607 values.

What stops it: a frequency of 0, and the test bit (the accumulator does not move).

What empties it: if every bit becomes 0 it stays 0, and noise is silent until the test
bit fills it again. See "Two waveforms at once" for how that happens.

- Why: published (the register's length, its feedback and which bits are read).
- Model: yes, bit for bit, for the register itself. The test bit fills it with ones at
  once in the model; on the chip it fills over a moment (provisional).
- Chips: the same register on both.

### Two waveforms at once

More than one waveform bit set does not add the waveforms. They share the lines that
feed the output's converter, and a line that one waveform holds low pulls its
neighbours down. The result is thinner and quieter than either, and is not the same on
the two chips.

| Control                      | What the model plays                                                                                  | Behind it                                                                                                                                  |
|------------------------------|-------------------------------------------------------------------------------------------------------|--------------------------------------------------------------------------------------------------------------------------------------------|
| $51 pulse + triangle         | nothing while the pulse is low; while it is high, a table for each chip                               | measured: one period of a held note read off a recording (Antics), a table fitted to it, for each chip                                     |
| $61 pulse + sawtooth         | the $51 table                                                                                         | fitted: closest of the choices on two tunes                                                                                                |
| $31 triangle + sawtooth      | a table read with the sawtooth's value alone                                                          | measured on both chips (Exon Runner)                                                                                                       |
| $71 all three                | 8580: the $31 table while the pulse is high. 6581: the $51 table                                      | fitted, weakly: no tune holds it alone                                                                                                     |
| $C1 noise + pulse            | 8580: the noise register empties and the voice is silent. 6581: thinned noise while the pulse is high | 8580: measured as silence (Great Compactor Sampler); that the register is what empties is provisional. 6581: open, two recordings disagree |
| noise + triangle or sawtooth | the bits both have high, thinned                                                                      | provisional: never checked on either chip                                                                                                  |

What $31 sounds like: on the 8580 nearly silent until the last eighth of the period,
then a short rise to full height. On the 6581 a few narrow spikes: quiet and thin.

- Why: the shared lines are published; the tables are not. A plain "bits both have
  high" rule was tried for $51 and did not match either chip.
- Model: in part, as the table says.
- Chips: differ, and two 6581s may differ from each other (one chip measured).

**Example `noise-emptied`** (8580, then 6581)

| cycle  | register | value | what                   |
|--------|----------|-------|------------------------|
| 0      | $D418    | $0F   | volume 15              |
| 0      | $D403    | $08   | pulse width $800       |
| 0      | $D406    | $F0   | sustain 15             |
| 0      | $D400    | $67   | frequency $1167        |
| 0      | $D401    | $11   |                        |
| 0      | $D404    | $C1   | noise + pulse, gate on |
| 100000 | $D404    | $81   | noise alone            |
| 200000 | $D404    | $89   | the test bit           |
| 200100 | $D404    | $81   | noise alone again      |

Look for: on the 8580 the voice stops moving once the attack is over and stays at one level, also as noise alone from cycle 100000; after the test bit at 200000 the noise is back. On the 6581 the model has noise all the way; what the chip does there is open.

### No waveform

With no waveform bit set the converter's input is left with what it last had. On a chip
that drains away in time. In the model the voice stays at the level it had: a level, not
a sound, and it still follows the envelope.

- Why: published that it floats and drains. Measured on fourteen tunes that leave their
  voices like this with the envelope up, most for a frame at a time: the recordings of
  both chips fit a level kept for a second or longer, and not one that falls within
  milliseconds. Many tunes do it between notes, so it is heard.
- Model: provisional. The level is kept without end; how long a chip keeps it past a
  second is not measured.

**Example `no-waveform`** (either chip)

| cycle | register | value | what                       |
|-------|----------|-------|----------------------------|
| 0     | $D418    | $0F   | volume 15                  |
| 0     | $D406    | $F0   | sustain 15                 |
| 0     | $D400    | $67   | frequency $1167            |
| 0     | $D401    | $11   |                            |
| 0     | $D404    | $21   | sawtooth, gate on          |
| 50000 | $D404    | $01   | no waveform, gate still on |

Look for: from cycle 50000 the sawtooth stops and the voice stays where the sawtooth stood, a little over a quarter of the way up its ramp.

### The test bit

While it is set the accumulator is held at 0, and the noise register is filled with
ones. When it is cleared the oscillator starts from the beginning of its period. A
pulse reads high while the bit is set. The envelope is not touched.

- Why: published (the die's logic). That the envelope is left alone was also measured:
  a rule that the test bit empties the envelope was in the model for a while and was
  taken out, because 15 tunes that hold the bit all matched their recordings as well
  or better without it, and one (Rawsynth) was nearly silent with it and loud on the
  chip.
- Model: yes, with the noise register filled at once (provisional).
- Chips: the same on both.

**Example `test-bit`** (either chip)

| cycle | register | value | what                    |
|-------|----------|-------|-------------------------|
| 0     | $D418    | $0F   | volume 15               |
| 0     | $D406    | $F0   | sustain 15              |
| 0     | $D400    | $67   | frequency $1167         |
| 0     | $D401    | $11   |                         |
| 0     | $D404    | $29   | sawtooth, test, gate on |
| 20000 | $D404    | $21   | test off                |

Look for: no sawtooth until cycle 20000, only a level that follows the envelope. Then the first drop comes in cycle 23765, one whole period after the release: the wave began at its start.

### Sync and ring modulation

Both tie a voice to the one before it: voice 1 to voice 3, voice 2 to voice 1, voice 3
to voice 2. Only the other voice's accumulator matters, so it can be silent (no
waveform, gate off, or voice 3 switched off).

- **Sync** ($02): each time the other voice's top bit goes from 0 to 1, this voice's
  accumulator is set to 0. The pitch heard is then the other voice's, and this voice's
  frequency register changes the tone: sweeping it gives the tearing sound sync is
  known for.
- **Ring modulation** ($04): the triangle is turned round by the other voice's top
  bit as well as its own. That gives sums and differences of the two pitches: bells
  and metal. It acts on the triangle only; with another waveform the bit does nothing.
  The triangle is turned over while the other voice's top bit is 0. Alone that is only
  the sign of the voice; with sync from the same voice it decides that each restart
  begins at the bottom of the triangle.

- Why: published, except the sense of the ring bit: descriptions say the triangle is
  turned over while the other bit is 1, and recordings of both chips show the opposite
  (measured on 23 tunes).
- Model: yes, bit for bit. Of two syncs in the same cycle, one triggering the other,
  each is taken from the oscillators as they stood before either was set back (a
  corner not checked).
- Chips: the same on both.

**Example `sync`** (either chip)

| cycle | register | value | what                             |
|-------|----------|-------|----------------------------------|
| 0     | $D418    | $0F   | volume 15                        |
| 0     | $D406    | $F0   | sustain 15                       |
| 0     | $D400    | $00   | voice 1 frequency $3000          |
| 0     | $D401    | $30   |                                  |
| 0     | $D40E    | $67   | voice 3 frequency $1167          |
| 0     | $D40F    | $11   |                                  |
| 0     | $D404    | $23   | voice 1: sawtooth, sync, gate on |

Look for: without the sync bit the sawtooth drops 721 times a second. With it, 785 times: three in each period of voice 3, the last cut short. The pitch is voice 3's 261.6 Hz, though voice 3 is silent.

**Example `ring`** (either chip)

| cycle | register | value | what                             |
|-------|----------|-------|----------------------------------|
| 0     | $D418    | $0F   | volume 15                        |
| 0     | $D406    | $F0   | sustain 15                       |
| 0     | $D400    | $00   | voice 1 frequency $3000          |
| 0     | $D401    | $30   |                                  |
| 0     | $D40E    | $67   | voice 3 frequency $1167          |
| 0     | $D40F    | $11   |                                  |
| 0     | $D404    | $15   | voice 1: triangle, ring, gate on |

Look for: the triangle jumps each time voice 3's top bit changes; a plain triangle never jumps. With $25 (sawtooth and the ring bit) the wave is the plain sawtooth.

## The envelope

Each voice has a level from 0 to 255 that its waveform is multiplied by. The gate bit
drives it:

- **Gate on**: the level rises by one at a time to 255 (attack), from wherever it
  stands. Then it falls (decay) until it equals the sustain level, sustain × 17, and
  stays.
- **Gate off**: it falls to 0 (release) and stays until the next gate on.

A counter that runs all the time sets the pace. A step is taken when the counter
equals the number for the rate in use, and the counter then starts again from 0.

| Rate | Cycles a step | Attack, 0 to 255 | Rate | Cycles a step | Attack, 0 to 255 |
|------|---------------|------------------|------|---------------|------------------|
| 0    | 9             | 2 ms             | 8    | 392           | 100 ms           |
| 1    | 32            | 8 ms             | 9    | 977           | 250 ms           |
| 2    | 63            | 16 ms            | 10   | 1954          | 500 ms           |
| 3    | 95            | 24 ms            | 11   | 3126          | 800 ms           |
| 4    | 149           | 38 ms            | 12   | 3907          | 1 s              |
| 5    | 220           | 56 ms            | 13   | 11720         | 3 s              |
| 6    | 267           | 68 ms            | 14   | 19532         | 5 s              |
| 7    | 313           | 80 ms            | 15   | 31251         | 8 s              |

The attack is a straight line. Decay and release use the same table but slow down as
the level falls: from 93 down a step takes twice as long, from 54 four times, from 26
eight, from 14 sixteen, from 6 thirty. That makes the fall roughly exponential, and
about three times as long as the attack at the same rate.

- Why: published (datasheet times; the counters from the die analyses).
- Model: yes, step for step. The chip's counter has 32767 states where the model's has
  32768, so a wait for it to come round is one cycle longer here.
- Chips: the same on both.

**Example `envelope`** (either chip)

| cycle  | register | value | what                 |
|--------|----------|-------|----------------------|
| 0      | $D418    | $0F   | volume 15            |
| 0      | $D405    | $88   | attack 8, decay 8    |
| 0      | $D406    | $48   | sustain 4, release 8 |
| 0      | $D400    | $67   | frequency $1167      |
| 0      | $D401    | $11   |                      |
| 0      | $D404    | $21   | sawtooth, gate on    |
| 500000 | $D404    | $20   | gate off             |

Look for: the level reaches 255 at cycle 99959 (101 ms), falls to the sustain level 68 by cycle 183063 and stays. After the gate off it is down to 34 at cycle 542135 and at 0 at cycle 713047, 216 ms after the gate off.

### Sustain changed while the note is held

The decay stops when the level **equals** the sustain level. It does not check whether
it is below. So if the sustain register is raised above the level while a note is
held, the level never meets it again and falls all the way to 0. Lowered, the decay
goes on down to the new level. The level never rises back to a sustain level.

- Why: published.
- Model: yes.

**Example `sustain-raised`** (either chip)

| cycle | register | value | what              |
|-------|----------|-------|-------------------|
| 0     | $D405    | $00   | attack 0, decay 0 |
| 0     | $D406    | $40   | sustain 4         |
| 0     | $D404    | $21   | sawtooth, gate on |
| 50000 | $D406    | $80   | sustain 8         |

Look for: the level holds at 68 until cycle 50000, then falls to 0 within 5000 cycles, though the sustain asked for is higher. With $20 in place of $80 it falls to 34 and holds.

### The delay after a change of rate

The pace counter is never set back by the gate or by a write. It only starts again
when it **equals** the number of the rate in use. If the rate is changed to one whose
number is already behind the counter, the counter has to run on to its top, 32768, and
come round: up to 33 ms in which the envelope does nothing.

It happens most at a new note: the old note was in a slow decay or release, its
counter somewhere in the thousands, and the new attack's number is 9 or 32. The note
then starts late, by an amount that depends on where the counter stood, so a row of
equal notes comes out uneven. Players work around it: see "Hard restart" in
`techniques`.

- Why: published.
- Model: yes. Where the counter stands when a real machine is switched on cannot be
  known; the model starts it at 0.
- Chips: the same on both.

**Example `envelope-delay`** (either chip)

| cycle | register | value | what                                                     |
|-------|----------|-------|----------------------------------------------------------|
| 0     | $D405    | $00   | attack 0, decay 0                                        |
| 0     | $D406    | $0F   | sustain 0, release 15: the counter now runs toward 31251 |
| 20000 | $D404    | $21   | sawtooth, gate on                                        |

Look for: the level stays at 0 until cycle 32776, 13 ms after the gate. With $00 in place of $0F in the second write, it starts rising at cycle 20006.

## The filter

One filter for the whole chip. Each voice goes either through it or past it ($D417),
and what comes out of the filter is the sum of the outputs switched on in $D418:
low-pass (what is below the cutoff), band-pass (what is around it), high-pass (what
is above). Low-pass and high-pass together leave a notch at the cutoff. Each falls
off at 12 dB an octave (band-pass at 6 on each side). Resonance raises what is right
at the cutoff.

With no output switched on, a voice sent through the filter is not heard.

The cutoff register is 11 bits. What frequency a value means is where the chips part:

| Cutoff register | 0   | 256  | 512  | 768  | 1024 | 1536 | 2047  |
|-----------------|-----|------|------|------|------|------|-------|
| 8580, Hz        | 30  | 1566 | 3102 | 4638 | 6174 | 9246 | 12312 |
| 6581, Hz        | 280 | 285  | 290  | 340  | 670  | 5000 | 11988 |

- **8580**: a straight line, 30 Hz and 6 Hz a step (measured on one tune, RoboCop 3,
  and in line with published measurements). Resonance takes the peak from none to
  about 7.6 dB. The notch is 20 dB deep, not bottomless (measured).
- **6581**: flat near 290 Hz for the lower third of the register, then a steep rise
  (measured on ten tunes, guessed above register 1408). So most of the register's
  lower range does nothing on this chip, and the upper range is touchy. The second
  6581 in the recordings reads 5 to 30 times higher at the same values: on a 6581 the
  curve is the chip's own.
- **6581, moved by the signal**: a loud signal shifts the cutoff as it swings, which
  adds overtones and makes a filtered 6581 sound rougher and brighter the louder it is
  driven (fitted on 23 tunes).
- **6581, the rest**: its low-pass lets a little of the top through (a floor 30 dB
  down), its high-pass is weaker than the other two, and its resonance is milder than
  the 8580's (fitted, the resonance weakly).
- **Both**: a loud signal is bent a little at the filter's input, which adds overtones
  a clean filter would not (fitted on the 8580, the same value borrowed for the 6581).
- **Both**: the low-pass and high-pass outputs come out upside down against a voice
  that goes past the filter; the band-pass does not (measured on recordings of both
  chips). A filtered voice alone sounds the same either way. It is heard where a
  filtered voice and an unfiltered one share a note: what would add cancels.

- Why: the filter's layout is published; every number is measured or fitted.
- Model: in part. Inside what the recordings of these two chips show, not exact, and
  the 6581 is one chip of many.
- Not modeled: the external input ($08 in $D417 does nothing here).

**Example `filter-low-pass`** (8580, then 6581)

| cycle | register | value | what                                     |
|-------|----------|-------|------------------------------------------|
| 0     | $D418    | $1F   | volume 15, low-pass                      |
| 0     | $D417    | $01   | voice 1 through the filter, no resonance |
| 0     | $D416    | $20   | cutoff register 256                      |
| 0     | $D406    | $F0   | sustain 15                               |
| 0     | $D400    | $67   | frequency $1167                          |
| 0     | $D401    | $11   |                                          |
| 0     | $D404    | $21   | sawtooth, gate on                        |

Look for: the sawtooth's sharp drop is rounded off: on the 8580 the cutoff is 1566 Hz, on the 6581 285 Hz, so the 6581 is the duller of the two by far. With $D416 = $80 (register 1024) the 8580 is nearly open at 6174 Hz and the 6581 is at 670 Hz.

## The volume register

The low four bits of $D418 scale everything, 0 to 15. They also scale a steady level
that the chip adds to the mix, so a change of volume moves the output even when no
voice sounds: a click, or, changed thousands of times a second, a sound of its own
(see "Samples through the volume register" in `techniques`).

- **6581**: that level is large, bigger than the music (measured: the step when a
  tune first sets the volume, on three recordings).
- **8580**: about a tenth of that and the other way (measured the same way on two).
  The same writes are about 21 dB quieter.
- **Both**: a voice sent through the filter takes its share of that level with it, so
  switching a voice's filter bit moves the output too (measured on the 6581 on one
  tune, Beyond Castle Wolfenstein, whose speech is made that way; provisional in its
  amount, since on the 6581 one routed voice under the low-pass wants about a quarter
  while three under LP+BP want slightly over a third; on the 8580 both agree near 0.38,
  taken as a third on both). The low-pass hands the share back upside down: with all
  three voices through it the steady level is its own size the other way up, so samples
  through the volume register keep their loudness and come out inverted (measured on
  two tunes, both chips).
- **6581**: voice 3 switched off with `$80` of `$D418`, while it goes past the filter,
  takes its share of that level away with its sound, so setting or clearing the bit
  moves the output (published voltmeter readings of one chip, and one recording). On
  the 8580 the share is taken to stay (provisional).

- **6581 only**: the sixteen values are not evenly spaced. Volume 8 passes 0.62 of what
  15 does, where an even scale gives 0.53; the steps shrink toward 15 (measured on 13
  recordings of one chip; a second chip shows the same shape). The 8580's are even.
- **Both**: a voice's level is not counted from the middle of its waveform. On the 6581
  the zero sits below mid code (about three eighths of the way up, DAC code 1536); on
  the 8580 it sits above mid code (about three fifths of the way up, DAC code 2400). So
  on both chips an open envelope moves the steady level by itself: each note carries
  its envelope as a low thump (of opposite sign on the two revisions), and a voice held
  at one level under an open envelope changes how loud volume-register samples are. On
  the 6581 three voices held at the bottom leave a sixth of the level, one leaves 0.7
  (measured); on the 8580 opening direct voices boosts volume-register samples because
  the voice pedestal adds to the chip's negative volume DC (measured).

- Model: yes, at the measured levels. Whether the level's sign is the chip's own or
  the recording equipment's is not known. What voices held at the top add is not
  settled: recordings of one setup differ.

**Example `volume-steps`** (6581, then 8580)

| cycle | register | value | what      |
|-------|----------|-------|-----------|
| 0     | $D418    | $0F   | volume 15 |
| 500   | $D418    | $00   | volume 0  |
| 1000  | $D418    | $0F   |           |
| 1500  | $D418    | $00   |           |
| 2000  | $D418    | $0F   |           |
| 2500  | $D418    | $00   |           |
| 3000  | $D418    | $0F   |           |
| 3500  | $D418    | $00   |           |

Look for: a square wave of about 985 Hz with every voice silent (go on alternating to hear it). On the 6581 each step is 0.9 of full scale; on the 8580 0.08.

## What can be read

- **$D41B, OSC3**: the top 8 bits of voice 3's waveform, whatever waveform is chosen.
- **$D41C, ENV3**: voice 3's envelope level.
- **$D419, $D41A**: the paddles. Not connected in the model: always $FF.
- **Any other register**: the chip does not answer, and the reader gets the last value
  that was written to any register. On the chip that fades after a while; in the
  model it does not (not modeled).

Voices 1 and 2 cannot be read. Bit 7 of $D418 takes voice 3 out of the mix, so it can
run as a source of numbers without being heard, unless it is sent through the filter:
then it is heard anyway (published).

- Model: yes.

**Example `osc3`** (either chip)

| cycle | register | value | what                       |
|-------|----------|-------|----------------------------|
| 0     | $D418    | $8F   | volume 15, voice 3 off     |
| 0     | $D40E    | $00   | voice 3 frequency $1000    |
| 0     | $D40F    | $10   |                            |
| 0     | $D414    | $F0   | voice 3 sustain 15         |
| 0     | $D412    | $21   | voice 3: sawtooth, gate on |

Look for: nothing is heard. $D41B reads 62 after 1000 cycles and 113 after 10000, climbing by one every 16 cycles and starting over every 4096; $D41C reads 255 once the attack is done.

## What the machine adds

- **Coupling**: the output passes a capacitor that removes any steady level: a step
  dies away in about 25 ms (measured, the whole recording chain's). It is inside the
  model, so a steady level is never heard, only its changes.
- **Treble**: the board dulls the top a little, from about 15 kHz (from the circuit
  diagram, not fitted). The players and the instrument apply it; the bare chip model
  (`SidRunner`) does not.
- **Hiss**: a real chip is never silent. The 6581 recordings idle at about 61 dB
  below full scale, the 8580 lower (measured on the 6581, inferred on the 8580). In
  the model it is off unless asked for.

## What is not in the model

- The converters that turn the waveform and the envelope into a voltage are exact in
  the model. The 6581's are not: its waveform steps were measured about 2 % short of
  doubling, which did not change any tune's match and was left out.
- The external input.
- The slow fading of a value read from a write-only register, and the slow filling of
  the noise register under the test bit.
- Differences between one 6581 and the next, beyond the one measured.
- An NTSC machine is the same chip on a faster clock. The model runs on it, but no
  recording of one was compared.
