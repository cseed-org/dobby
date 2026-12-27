"""The second test: the same meeting in a loud room, with a crowd talking in the background. It runs
inside the container like measure.py, and uses its parts. See README.md."""

import json
import os
import sys
import time

import measure
import score

# 15 minutes each of four other meetings from the AMI Meeting Corpus (CC BY 4.0), 16 people. Folded
# into three layers of five minutes, that is a crowd in which about 12 people talk at any time.
CROWD = {
    "ES2002b": "b3a9ce1bc0a9756c0f60045bee2f896c2f3e85002b8778d3ff3fc02a846dbb15",
    "ES2008b": "decfe01c4a0a6276fbb6512307fb90e9ca74c8513f689c7826c2ee322ee5b98b",
    "IS1006b": "0dc69660cf4eddaa1365a5bff1700cb71dbad7fb5c579a873aec53af882a40e4",
    "TS3005b": "4bac5a9efa23bacd1a77f5a16305fe28944b034fffc6ba007ed83333163edddf",
}
CROWD_FROM, LAYERS, LAYER = 300, 3, 300
QUIETER = (
    "https://github.com/k2-fsa/sherpa-onnx/releases/download/speech-enhancement-models/dpdfnet2.onnx",
    "ce35d6025fc71df0ef10d1540e1b7916837bbfe5f6896deb744508d2cad487a9",
)
MODELS = ("parakeet-v2", "parakeet-v3")
# How much louder than the crowd the people at the table are, in decibels.
LEVELS = (10, 5, 0)
CLEANED = 5
ALONE = 120


def crowd():
    for name, wanted in CROWD.items():
        url = f"{measure.AMI}/AMICorpusMirror/amicorpus/{name}/audio/{name}.Mix-Headset.wav"
        found = measure.cut((url, wanted), CROWD_FROM, LAYERS * LAYER)
        (measure.HOME / f"{name}.raw").write_bytes(found)


def stage_mix():
    import numpy as np

    def loudness(samples):
        return float(np.sqrt((samples**2).mean()))

    table = np.fromfile(measure.HOME / "meeting.raw", dtype="<i2").astype(np.float32)
    babble = np.zeros(LAYER * measure.RATE, dtype=np.float32)
    for name in CROWD:
        tracks = np.fromfile(measure.HOME / f"{name}.raw", dtype="<i2").astype(np.float32)
        for track in tracks.reshape(LAYERS, -1):
            babble += track / loudness(track)
    babble = np.tile(babble / loudness(babble), measure.LENGTH // LAYER)

    # The meeting is as loud as it is while somebody speaks.
    speaking = np.zeros(len(table), dtype=bool)
    for word in json.loads((measure.HOME / "words.json").read_text()):
        speaking[int(word["start"] * measure.RATE) : int(word["end"] * measure.RATE)] = True
    voices = loudness(table[speaking])
    for level in LEVELS:
        behind = babble * voices / 10 ** (level / 20)
        both = table + behind
        # Not clipped, and the crowd alone is as loud as it is behind the meeting.
        scale = 0.9 * 32767 / np.abs(both).max()
        for name, samples in ((f"crowd{level}", both), (f"alone{level}", behind)):
            (samples * scale).astype("<i2").tofile(measure.HOME / f"{name}.raw")


def stage_clean():
    import numpy as np
    import sherpa_onnx as so

    config = so.OfflineSpeechDenoiserConfig(
        model=so.OfflineSpeechDenoiserModelConfig(
            dpdfnet=so.OfflineSpeechDenoiserDpdfNetModelConfig(
                model=str(measure.HOME / "quieter.onnx")
            ),
            num_threads=1,
        )
    )
    cleaner, samples = so.OfflineSpeechDenoiser(config), measure.sound(f"crowd{CLEANED}")
    began = time.monotonic()
    result = cleaner(samples, measure.RATE)
    seconds = time.monotonic() - began
    if result.sample_rate != measure.RATE:
        raise ValueError(f"it answers with {result.sample_rate} samples a second")
    cleaned = np.clip(np.asarray(result.samples, dtype=np.float32), -1, 1) * 32767
    cleaned.astype("<i2").tofile(measure.HOME / "cleaned.raw")
    measure.tell(seconds=seconds)


def wrong(facts, pieces, words):
    """Wrong words for each 100 said, counting those that no piece holds."""

    def inside(piece):
        return [word for word in words if piece[0] <= measure.middle(word) < piece[1]]

    held = {id(word) for piece in pieces for word in inside(piece)}
    missed = sum(len(score.normal(word["text"])) for word in words if id(word) not in held)
    said = sum(len(score.normal(word["text"])) for word in words)
    errors = missed
    for fact in facts:
        errors += score.compare(inside((fact["start"], fact["end"])), fact["text"])["errors"]
    return f"{100 * errors / said:.0f} ({100 * missed / said:.0f} not noticed as speech)"


def main():
    began = time.monotonic()
    ends = began + int(os.environ.get("MINUTES", "15")) * 60
    os.nice(19)
    watch, start_heat = measure.Watch(), measure.degrees()
    measure.say("Downloading")
    measure.prepare(
        {name: measure.MODELS[name] for name in MODELS},
        (measure.save, "quieter.onnx", QUIETER),
        (measure.in_turn, measure.recording, measure.transcript, crowd),
    )
    downloaded = time.monotonic() - began
    words = json.loads((measure.HOME / "words.json").read_text())

    def run(name, *what, script=measure.__file__):
        return measure.stage(watch, name, ends - time.monotonic(), *what, script=script)

    run("mix", "mix", script=__file__)

    print("sherpa-onnx 2.0.4; 10 minutes of a public meeting, 4 people, 1 microphone on the table,")
    print("behind it a crowd of about 12 voices at once. Wrong words in 100:")

    def table(sound, title):
        found = run(f"vad, {title}", "pieces", sound)
        if not found:
            print(f"  {title}: not measured")
            return
        pieces = [tuple(piece) for piece in found[0]["pieces"]]
        for model in MODELS:
            facts = run(f"{model}, {title}", "write", model, "3", json.dumps(pieces), sound)
            done = len(facts) == len(pieces)
            result = wrong(facts, pieces, words) if done else "not finished"
            print(f"  {title}, {model}: {result}")

    # What matters less comes last: the time limit cuts off the end.
    table("meeting", "no crowd")
    for level in LEVELS:
        table(f"crowd{level}", f"crowd at {level} dB")

    print(f"The crowd alone, {ALONE // 60} minutes, nobody at the table speaks. Words written a minute:")
    for level in LEVELS:
        found = run(f"vad, crowd alone at {level} dB", "pieces", f"alone{level}")
        if not found:
            print(f"  as loud as at {level} dB: not measured")
            continue
        pieces = [tuple(piece) for piece in found[0]["pieces"] if piece[1] <= ALONE]
        for model in MODELS:
            facts = run(
                f"{model}, crowd alone at {level} dB",
                *("write", model, "3", json.dumps(pieces), f"alone{level}"),
            )
            result = "not finished"
            if len(facts) == len(pieces):
                written = [word for fact in facts for word in score.normal(fact["text"])]
                result = f"{len(written) / (ALONE / 60):.0f}, in {len(pieces)} pieces"
                measure.say(" ".join(written)[:300])
            print(f"  as loud as at {level} dB, {model}: {result}")

    cleaning = run("noise removal", "clean", script=__file__)
    if cleaning:
        rate = cleaning[0]["seconds"] / (measure.LENGTH / 60)
        most = watch.most.get("noise removal", 0)
        print(f"Noise removal (DPDFNet 2, 1 thread): {rate:.0f} s a minute, most memory {most} MB")
        print("Wrong words in 100 after it:")
        table("cleaned", f"crowd at {CLEANED} dB")
    else:
        print("Noise removal: not measured")
    return measure.report_computer(watch, start_heat, began, downloaded)


if __name__ == "__main__":
    if len(sys.argv) > 1:
        globals()[f"stage_{sys.argv[1]}"](*sys.argv[2:])
    else:
        sys.exit(main())
