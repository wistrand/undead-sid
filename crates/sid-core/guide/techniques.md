# What people do with the SID chip

The ways of playing the chip that its music is known for, each with the behavior it
rests on. Read `chip` first: this part points back at it and uses its words and its
form of example (cycles from a chip just switched on, 19656 cycles a frame).

Music for the chip is a program that writes registers, most often once a video frame,
50 times a second. Nearly everything below is a pattern of writes from frame to frame.
What is said here about which tunes do what comes from this project's own reading of
tunes' register writes; where a statement is common knowledge that the project has not
checked, it says so.

## Hard restart

**The problem**: a new note can start up to 33 ms late, and not by the same amount
each time ("The delay after a change of rate" in `chip`). The old note's envelope is
part-way down, its pace counter is high, and the new attack has to wait for the
counter to wrap around.

**What players do**: get the envelope and its counter into a known state before the
next note, so that the attack starts at once. One way, shown below: two frames before
the note, clear the gate and write 0 to both envelope registers. The fastest rate has
the smallest number, so the counter is caught soonest, and the level is at 0 by the
time the note comes. One frame ahead is not enough: the counter may need 33 ms to wrap
around before the fast release even begins.

A second way, seen in this project's tunes: a frame with the test bit and the gate set
and no waveform before each note (RoboCop 3 does it on nearly every note). The envelope
attacks during that frame with no tone, and the waveform comes in a frame later, at
level, from the start of its period, so every note begins alike. See "The test bit".

- Model: yes. The delay is in the model as the published analyses have it, so a tune's
  hard restarts are needed here as on the chip. The test-bit frame was compared with
  a recording on one tune (RoboCop 3): the level a frame after it is the recording's.
- Not surveyed here: which players use the first way. The example is the model's
  arithmetic.

**Example `late-note`** (either chip)

| cycle  | register | value | what                    |
|--------|----------|-------|-------------------------|
| 0      | $D403    | $08   | pulse width $800        |
| 0      | $D405    | $09   | attack 0, decay 9       |
| 0      | $D406    | $8A   | sustain 8, release 10   |
| 0      | $D400    | $67   | frequency $1167         |
| 0      | $D401    | $11   |                         |
| 0      | $D418    | $0F   | volume 15               |
| 0      | $D404    | $41   | pulse, gate on          |
| 196560 | $D404    | $40   | frame 10: gate off      |
| 216216 | $D404    | $41   | frame 11: gate on again |

Look for: the second note does not start at frame 11. The level stands still at 126 for 31841 cycles (32 ms, a frame and a half) before the attack begins.

**Example `hard-restart`** (either chip)

| cycle  | register | value | what                          |
|--------|----------|-------|-------------------------------|
| 0      | $D403    | $08   | pulse width $800              |
| 0      | $D405    | $09   | attack 0, decay 9             |
| 0      | $D406    | $8A   | sustain 8, release 10         |
| 0      | $D400    | $67   | frequency $1167               |
| 0      | $D401    | $11   |                               |
| 0      | $D418    | $0F   | volume 15                     |
| 0      | $D404    | $41   | pulse, gate on                |
| 176904 | $D404    | $40   | frame 9: gate off             |
| 176904 | $D405    | $00   | and both envelope registers 0 |
| 176904 | $D406    | $00   |                               |
| 216216 | $D405    | $09   | frame 11: the envelope again  |
| 216216 | $D406    | $8A   |                               |
| 216216 | $D404    | $41   | gate on                       |

Look for: the level is 0 when frame 11 comes, and the attack begins 6 cycles after the gate. With the three writes of frame 9 moved to frame 10, the level is still at its sustain when the note comes and the attack waits 12301 cycles.

**Example `test-bit-restart`** (either chip)

| cycle | register | value | what                          |
|-------|----------|-------|-------------------------------|
| 0     | $D403    | $08   | pulse width $800              |
| 0     | $D405    | $00   | attack 0, decay 0             |
| 0     | $D406    | $A9   | sustain 10, release 9         |
| 0     | $D400    | $67   | frequency $1167               |
| 0     | $D401    | $11   |                               |
| 0     | $D418    | $0F   | volume 15                     |
| 0     | $D404    | $09   | test and gate, no waveform    |
| 19656 | $D404    | $41   | frame 1: pulse, gate still on |

Look for: during the first frame the voice gives no tone, while the level rises to 255 and settles at the sustain level 170. At frame 1 the pulse begins at that level and at the start of its period: low for half a period, 1882 cycles, then high.

## Arpeggios in place of chords

With only three voices available, a chord is played on one voice by stepping through its
notes, a new one each frame or two: too fast to hear as a melody, so it is heard as a
chord with a buzz of its own. Only the frequency registers are written; the gate stays
on, so the envelope runs through as for one note.

- Rests on: the oscillator takes a new frequency at once, with no break in the wave.
- Seen in this project's tunes: major and minor triads, four-note chords with the
  octave (Comic Bakery, Arkanoid, Cybernoid II).
- Model: yes.

**Example `arpeggio`** (either chip)

| cycle | register | value | what               |
|-------|----------|-------|--------------------|
| 0     | $D418    | $0F   | volume 15          |
| 0     | $D406    | $F0   | sustain 15         |
| 0     | $D400    | $67   | C: frequency $1167 |
| 0     | $D401    | $11   |                    |
| 0     | $D404    | $21   | sawtooth, gate on  |
| 19656 | $D400    | $ED   | frame 1, E: $15ED  |
| 19656 | $D401    | $15   |                    |
| 39312 | $D400    | $13   | frame 2, G: $1A13  |
| 39312 | $D401    | $1A   |                    |
| 58968 | $D400    | $67   | frame 3, C again   |
| 58968 | $D401    | $11   |                    |

Look for: three pitches, 261.6, 329.6 and 392.0 Hz, a frame each, then round again (go on in the same way to hear the chord). The level never moves: one note to the envelope.

## Pulse width sweeps

A pulse wave's tone depends on its width ("Pulse width" in `chip`), so moving the
width a little each frame makes a held note move: the thick, slowly turning sound of
most basses and leads on the chip. Players sweep one way, or back and forth between
two widths.

- Rests on: the comparison is made every cycle against whatever the register holds.
- Seen in this project's tunes: back and forth, for example between $100 and $1F8
  (the basses of Commando, Kentilla and Hawkeye), and one way (the basses of Comic
  Bakery and Monty on the Run).
- Model: yes.

**Example `pulse-sweep`** (either chip)

| cycle | register | value | what             |
|-------|----------|-------|------------------|
| 0     | $D418    | $0F   | volume 15        |
| 0     | $D406    | $F0   | sustain 15       |
| 0     | $D400    | $67   | frequency $1167  |
| 0     | $D401    | $11   |                  |
| 0     | $D402    | $00   | pulse width $200 |
| 0     | $D403    | $02   |                  |
| 0     | $D404    | $41   | pulse, gate on   |
| 19656 | $D402    | $00   | frame 1: $300    |
| 19656 | $D403    | $03   |                  |
| 39312 | $D402    | $00   | frame 2: $400    |
| 39312 | $D403    | $04   |                  |
| 58968 | $D402    | $00   | frame 3: $500    |
| 58968 | $D403    | $05   |                  |

Look for: the high part of the wave shrinks frame by frame: 87.5 %, 81.25 %, 75 %, 68.75 % of the period. (A real sweep takes smaller steps, $20 or so a frame.)

## Drums

A drum is a few frames on one voice: a frame of noise for the hit, and a tone whose
pitch falls fast for the body. The waveform is changed from frame to frame while the
note runs, and the gate is often on for the first frame only, so the rest plays in the
release.

- Rests on: the control register can be rewritten at any time, and the envelope does
  not care which waveform is on.
- Seen in this project's tunes: pulse, noise, pulse; or triangle, noise, pulse, with
  the pitch falling by two to six octaves (Cybernoid II, Hawkeye, RoboCop 3).
- Model: yes. One caution on the 8580: a frame of noise + pulse empties the noise
  register ("Two waveforms at once"), and noise is then silent on that voice until
  the test bit is set once.

**Example `drum`** (either chip)

| cycle | register | value | what                     |
|-------|----------|-------|--------------------------|
| 0     | $D418    | $0F   | volume 15                |
| 0     | $D403    | $08   | pulse width $800         |
| 0     | $D405    | $08   | attack 0, decay 8        |
| 0     | $D406    | $08   | sustain 0, release 8     |
| 0     | $D400    | $00   | frequency $3000          |
| 0     | $D401    | $30   |                          |
| 0     | $D404    | $81   | noise, gate on           |
| 19656 | $D401    | $0C   | frame 1: frequency $0C00 |
| 19656 | $D404    | $40   | pulse, gate off          |
| 39312 | $D401    | $08   | frame 2: $0800           |
| 58968 | $D401    | $05   | frame 3: $0500           |
| 78624 | $D401    | $03   | frame 4: $0300           |

Look for: a frame of noise near full level, then a pulse tone that drops from 180 Hz to 45 Hz in three frames while the level dies away.

## Filter sweeps, and one filter for three voices

Moving the cutoff a step each frame, with some resonance, is the chip's sweeping "wow".
Because there is one filter, every voice sent through it gets the same sweep: players
choose with $D417 which voices take part, and the rest pass by clean. A drum that sets
the cutoff for itself changes the bass that shares the filter.

On a 6581 the same register values land somewhere else on each chip ("The filter" in
`chip`), so a sweep written on one machine sounds different on the next. The 8580
varies little from chip to chip (published; one 8580 was measured here).

- Seen in this project's tunes: 91 % of the cutoff's changes in 71 tunes are in runs
  of equal steps, frame after frame: a sweep is nearly always a straight line in the
  register.
- Model: in part, as the filter is.

**Example `filter-sweep`** (8580)

| cycle | register | value | what                                     |
|-------|----------|-------|------------------------------------------|
| 0     | $D418    | $1F   | volume 15, low-pass                      |
| 0     | $D417    | $F1   | resonance 15, voice 1 through the filter |
| 0     | $D416    | $08   | cutoff register 64                       |
| 0     | $D406    | $F0   | sustain 15                               |
| 0     | $D400    | $67   | frequency $1167                          |
| 0     | $D401    | $11   |                                          |
| 0     | $D404    | $21   | sawtooth, gate on                        |
| 19656 | $D416    | $10   | frame 1: 128                             |
| 39312 | $D416    | $18   | frame 2: 192                             |
| 58968 | $D416    | $20   | frame 3: 256                             |
| 78624 | $D416    | $28   | frame 4: 320                             |

Look for: the cutoff climbs from 414 Hz to 1950 Hz in four frames, and the sawtooth gets brighter with each (go on to hear the whole sweep). On the 6581 the same writes stay near 285 Hz throughout: nothing is heard to move.

## Samples through the volume register

A change of the volume moves the output on its own ("The volume register" in
`chip`). Written several thousand times a second with the values of a recorded
sound, that is a 4-bit sample player: drums, speech, guitar. It needs a timer
interrupt far faster than the frame, and takes the volume away from the music while
it plays.

- 6581 and 8580: about 21 dB apart. Samples made to be heard on a 6581 are far
  quieter on an 8580.
- Seen in this project's tunes: Arkanoid at about 9100 values a second, Great Giana
  Sisters at 6300, Turbo Outrun at 6000.
- 6581: what the voices are held at meanwhile changes the loudness. Many sample
  players park the voices on a pulse at frequency 0 with the gate on: at width $FFF the
  pulse stays low and takes level away (one voice leaves 0.7, three a sixth), at width 0
  or under the test bit it stays high and adds. See "The volume register".
- Model: yes, at the measured levels, and compared with recordings of those tunes.

The example is `volume-steps` in `chip`.

## Samples by other means

- **The test bit**: one tune in this project's set (Rawsynth) plays samples on voice 3
  by setting the test bit for 19 cycles in every sample, about 7800 times a second,
  which restarts the oscillator each time. The model plays it and it matches the
  recordings; it is what showed that the test bit leaves the envelope alone.
- **The filter bit, 6581**: switching a voice's filter bit at sample rate, with the
  voice silent (Beyond Castle Wolfenstein's speech). See "The volume register".
- **Pulse width**: said to be used the same way. Not looked at in this project: the
  model does what its pulse does, and no recording was compared.

## Combined waveforms as sounds

Two waveform bits at once give thin, hollow tones that no single waveform has ("Two
waveforms at once" in `chip`). Pulse + triangle ($51) is the common one, used as a
lead; its tone follows the pulse width, so it can be swept.

- Seen in this project's tunes: $51 as the main lead (Ghouls'n Ghosts), in arpeggios
  (Kentilla).
- 6581 and 8580 differ here more than anywhere but the filter, and so do two 6581s.
- Model: in part, as the table in `chip` says. Best for $51 and $31, which were read
  off recordings.

## Voice 3 as a modulator

A program can read voice 3's waveform (OSC3) and envelope (ENV3) and use the numbers:
added to another voice's frequency for vibrato, to the pulse width, to the cutoff. A
slow triangle on voice 3 is a ready-made wobble, noise a random source. Voice 3 is
then switched off with bit 7 of $D418 so that it is not heard.

- It takes a program that reads: a list of writes cannot do it, so there is no example
  here. The example `osc3` in `chip` shows what would be read.
- Model: yes. The players run the tune's own code and give it these reads cycle by
  cycle.

## Two and three chips

Some music is written for a machine with a second or third SID fitted, at another
address (from $D420 to $D7E0, or from $DE00 to $DFE0; the tune's file says where). Each is a
whole chip of its own: three more voices and another filter. Nothing joins them but
the program.

- Model: yes, as that many chips. How loud they are summed is this project's choice,
  not a measurement: there is no recording of such a machine to compare with.
