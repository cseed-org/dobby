# Speech test

It measures how fast a Raspberry Pi 5 turns a meeting into text, how much memory that takes, how many words are wrong,
and whether telling speakers apart is worth building. Delete this folder and `.github/workflows/speech.yml` once the
recorder is built and has tests of its own.

## Run it

As a normal user who may use Docker, on a 64-bit system. It needs no terminal:

```sh
curl -fsSL https://raw.githubusercontent.com/cseed-org/dobby/rewrite/rust/tests/speech/pi.sh | sh
```

To pin a commit, put it in the address and in `DOBBY_REF`: `curl … | DOBBY_REF=<commit> sh`. `MINUTES=30` gives it more
time than the usual 15. The figures are between the two dashed lines on standard output, and hold no names or addresses.

It downloads about 1.4 GB into one container and removes it all at the end, also when it is stopped or the connection
is lost. Only `kill -9` or a power cut leaves something: `docker rm -f dobby-speech-test` ends a container that still runs.

Other programs on the computer go first. The container gets 3 GB of memory and the smallest share of the processor, opens
no port and makes no volume. Raspberry Pi OS can ignore Docker's memory limit, so the test also watches its own memory. It
stops by itself above 80 °C, or when less than 3 GB of memory is left for the others. It
uses three threads at most, and four for about one minute of speech.

## What it measures

- **Recording:** ten minutes of meeting ES2004a, heard by one microphone in the middle of the table.
- **Pieces:** Silero VAD finds the speech, and pieces are at most 30 seconds long, as the recorder will do it.
- **Threads:** each number of threads gets its own share of the pieces, long and short ones alike. A model that runs out
  of time has done a mix of pieces from the whole meeting.
- **Wrong words:** changed, added and missing words for each 100 that were said. Case, punctuation, "um" and the way
  numbers are written don't count. When people talk at once, the better of two orders counts.
- **While the meeting runs:** the busiest minute, played at its real speed. For the whole meeting it is worked out. The
  delay counts from the end of a piece, so the first words of a long one are up to 30 seconds older.
- **Speakers:** speaking time that is wrong is the usual diarization error rate, without any tolerance.
  When the number of people isn't given, a threshold decides. The library's 0.5 found 47 people instead of 4, and 0.9 was
  the best of three tried on this same recording. With another meeting it can do worse.

The workflow "Speech test" runs it on GitHub's ARM computers, to show that it works and cleans up. For speed only a real Pi
counts: it took three times as long. The errors of Parakeet were the same within 1 word in 100, but Moonshine's were not.

## Results

### On a Raspberry Pi 5 with 16 GB

Measured on 2026-12-27, while other programs ran on it. Whisper ran out of time after 21 of the 45 pieces.

| Model | One minute of speech, 3 threads | Wrong words in 100 | Where one person speaks alone | Most memory |
| --- | --- | --- | --- | --- |
| Parakeet v2 | 8 s | 28 | 10 | 1284 MB |
| Parakeet v3 | 7 s | 26 | 10 | 1296 MB |
| Moonshine base | 5 s | 45 (35 on GitHub) | 21 | 486 MB |
| Whisper base.en | 16 s | 41 | 25 | 754 MB |

- **Parakeet keeps up easily,** and two threads (9 s and 8 s) are almost as fast as three. Four gain nothing.
- **Delay:** in the busiest minute at real speed, text came at most 9.6 s after its piece ended. Over the whole meeting it
  would be 18 s. Most of that is waiting: Silero VAD doesn't end a stretch while people keep talking, and the test only
  cuts it afterwards. The recorder should cut at 30 seconds while it listens.
- **Missed:** 6 of the wrong words in 100 were never noticed as speech, whatever the model.
- **Heat:** 48 °C before and 69 °C at most, never throttled. The test took 11 minutes.
- **Speakers:** 120 s for ten minutes, 350 MB. Told that there are four people, it gave 22 of 100 words to the wrong person
  or to nobody. Not told, it found six on GitHub's computer and got 28 wrong. That run did not finish on the Pi.

### In a loud room

Measured on GitHub's ARM computer, not on a Pi. Wrong words in 100:

| Crowd | Parakeet v2 | Parakeet v3 |
| --- | --- | --- |
| None | 28 | 25 |
| 10 dB quieter than the people at the table | 38 | 35 |
| 5 dB quieter | 50 | 52 |
| 5 dB quieter, noise removed first | 62 | 61 |
| As loud | 81 | 81 |

- **Notes need a quiet crowd.** At 5 dB every second word is wrong, and as loud as the table almost nothing is left.
- **Removing the noise first made it worse,** with DPDFNet 2 and its usual settings, the only ones tried.
- **When only the crowd is heard,** v2 writes 3 to 7 words a minute and v3 16 to 21, in whole sentences that look real. In a
  loud room v2 is the safer one.

## In a loud room

`TEST=crowd MINUTES=30` before `sh` runs the second test instead. It mixes a crowd of about 12 voices behind the same
meeting, 10, 5 and 0 dB quieter than the people at the table, and counts wrong words for Parakeet v2 and v3.

It also counts what they write when only the crowd is heard. Some of that is really said by somebody in the crowd, but
none of it belongs in the notes. Nothing removes the noise first, except in one last run at 5 dB.

The crowd is made of headset recordings, so it lacks the echo of a real room, and the people at the table don't raise
their voices as they would in one.

## What it uses

Everything is pinned by SHA-256 in `measure.py`.

| What | License |
| --- | --- |
| [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) 2.0.4 | Apache-2.0 |
| [Parakeet TDT 0.6b v2](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v2) and [v3](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3), NVIDIA | CC BY 4.0 |
| [Moonshine](https://github.com/moonshine-ai/moonshine) base, English | MIT |
| [Whisper](https://huggingface.co/openai/whisper-base.en) base.en, OpenAI | Apache-2.0 |
| [Silero VAD](https://github.com/snakers4/silero-vad) | MIT |
| [pyannote segmentation 3.0](https://huggingface.co/pyannote/segmentation-3.0) | MIT |
| [DPDFNet](https://github.com/ceva-ip/DPDFNet) 2, for removing noise | Apache-2.0 |
| [WeSpeaker](https://github.com/wenet-e2e/wespeaker) ResNet34-LM, trained on VoxCeleb | CC BY 4.0 |

Moonshine's streaming models are not published for sherpa-onnx, so its best English one that is stands in for them.

The recording, its transcript and the crowd (meetings ES2002b, ES2008b, IS1006b and TS3005b) are from the [AMI Meeting Corpus](https://groups.inf.ed.ac.uk/ami/corpus/), under
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). The test cuts out ten minutes, and makes them louder.
