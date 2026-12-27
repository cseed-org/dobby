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
no port and makes no volume. It stops by itself above 80 °C, or when less than 3 GB of memory is left for the others. It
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

The workflow "Speech test" runs it on GitHub's ARM computers. Those are not a Pi: the errors carry over, the speed doesn't.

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
