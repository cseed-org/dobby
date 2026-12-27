"""Runs inside the container that pi.sh starts: gets the models and a public recording of a meeting,
measures, and prints one block of text. Everything is pinned by SHA-256. See README.md.

    measure.py                 everything
    measure.py <stage> ...     one stage, in a process of its own, so its memory can be told
"""

import concurrent.futures
import hashlib
import io
import json
import os
import random
import signal
import subprocess
import sys
import tarfile
import threading
import time
import urllib.request
import xml.etree.ElementTree
import zipfile
from pathlib import Path

import score

HOME = Path("/tmp/speech")
RATE = 16000
MB = 1024 * 1024

# It stops by itself when the computer gets hotter than this, or other programs get less than this.
MOST_DEGREES = 80
LEAST_FREE_MB = 3072
MOST_MEMORY_MB = 3072

RELEASES = "https://github.com/k2-fsa/sherpa-onnx/releases/download"
AMI = "https://groups.inf.ed.ac.uk/ami"

PACKAGES = """
sherpa-onnx==2.0.4 \
  --hash=sha256:e6d37cbc0c68f944e22dd920b26dcabf7a83c395ed05d99165c06ab8c1fc83e8 \
  --hash=sha256:95bdde099e4dceb73d8579ee4a3840d0493522434345b80408f12cd1e2137079
sherpa-onnx-core==2.0.4 \
  --hash=sha256:a3660eb06de68740740877fc9362ef871f2ea37f9bc4b9daf1b6309f5ede54a0 \
  --hash=sha256:085a997fd0d12f1b0dcc98c72dfeed8127be31d88399fb28122c524cb4585698
numpy==2.5.5 \
  --hash=sha256:ae2b8285d0b4eed24739c3ca9ec0fa424a0247489c01e1d5fe2815a599e11d33 \
  --hash=sha256:824025655df929268bfe6b47ed91a00d14209a6f760847cf150be446829e1ce4
"""

# 10 minutes of ES2004a from the AMI Meeting Corpus (CC BY 4.0): four people around a table, heard
# by one microphone in the middle of it. Not from its start, where they mostly draw.
MEETING, FROM, LENGTH = "ES2004a", 420, 600
RECORDING = (
    f"{AMI}/AMICorpusMirror/amicorpus/{MEETING}/audio/{MEETING}.Array1-01.wav",
    "68b5dd97c28fddada84bd86faf1838afe10fd6235c0f6aa24a861c2053a450f2",
)
TRANSCRIPT = (
    f"{AMI}/AMICorpusAnnotations/ami_public_manual_1.6.2.zip",
    "b56e5babb2496b8795deeeda7e71178d7fbc9963f94276cf2a3f4b56ebbc9f9d",
)
VAD = (
    f"{RELEASES}/asr-models/silero_vad.onnx",
    "9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6",
)
SEGMENTATION = (
    f"{RELEASES}/speaker-segmentation-models/sherpa-onnx-pyannote-segmentation-3-0.tar.bz2",
    "24615ee884c897d9d2ba09bb4d30da6bb1b15e685065962db5b02e76e4996488",
)
VOICES = (
    f"{RELEASES}/speaker-recongition-models/wespeaker_en_voxceleb_resnet34_LM.onnx",
    "ce2c5db3fb2c438f1d58de35577c951bc27ea0d41ef74968de4a480a1a59e39b",
)
MODELS = {
    "parakeet-v2": (
        f"{RELEASES}/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8.tar.bz2",
        "32138e576b4f074155bb3c51f3a7c242c741948b5fce2c6e670cfbf43ccd4775",
    ),
    "parakeet-v3": (
        f"{RELEASES}/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2",
        "45894326b0394a80b928be7f80dad937e94275acd0ebbd8de356c95f4d539f9d",
    ),
    "moonshine-base": (
        f"{RELEASES}/asr-models/sherpa-onnx-moonshine-base-en-quantized-2026-02-27.tar.bz2",
        "43232c1d13013d37317163baec3135bd771a186a4356f28c889bab453bb0e891",
    ),
    "whisper-base.en": (
        f"{RELEASES}/asr-models/sherpa-onnx-whisper-base.en.tar.bz2",
        "475bc7052ce299c007f6d5d5407ba8601f819a2867f6eecee510ed17df581542",
    ),
}
# The most important first: what the time limit cuts off is the end. Seconds each may take when the
# limit is 15 minutes.
STAGES = [
    ("parakeet-v2", 200),
    ("speakers", 200),
    ("live", 90),
    ("parakeet-v3", 150),
    ("moonshine-base", 80),
    ("whisper-base.en", 80),
]
# The share of the pieces that each number of threads gets. Four threads leave nothing for the
# other programs, so they get about a minute of speech.
THREADS = {3: 4, 2: 4, 4: 1}
LIVE = (360, 420)


def say(text):
    print(text, file=sys.stderr)


# ---- Getting ready ----


def ask(url, headers=None):
    return urllib.request.urlopen(
        urllib.request.Request(url, headers={"User-Agent": "speech-test", **(headers or {})}),
        timeout=60,
    )


def fetch(source, headers=None):
    url, wanted = source
    # The meetings' server turns people away when they ask often.
    for wait in (5, 10, 20, 40, 60, None):
        try:
            with ask(url, headers) as answer:
                data = answer.read()
            break
        except OSError:
            if wait is None:
                raise
            time.sleep(wait)
    if hashlib.sha256(data).hexdigest() != wanted:
        raise ValueError(f"{url} is not the file this test was written for")
    return data


class Hashed:
    """Unpacks while it downloads, so the archive itself is never on the disk or in memory."""

    def __init__(self, answer):
        self.answer, self.hash = answer, hashlib.sha256()

    def read(self, size=-1):
        data = self.answer.read(size)
        self.hash.update(data)
        return data


def unpack(name, source):
    url, wanted = source
    folder = HOME / name
    folder.mkdir()
    with ask(url) as answer:
        hashed = Hashed(answer)
        with tarfile.open(fileobj=hashed, mode="r|bz2") as archive:
            for member in archive:
                file = Path(member.name).name
                # Of Whisper, the small form of each part is enough.
                big = name.startswith("whisper") and file.endswith("coder.onnx")
                if member.isfile() and "test_wavs" not in member.name and not big:
                    member.name = file
                    archive.extract(member, folder, filter="data")
        while hashed.read(MB):
            pass
    if hashed.hash.hexdigest() != wanted:
        raise ValueError(f"{url} is not the file this test was written for")


def save(name, source):
    (HOME / name).write_bytes(fetch(source))


def packages():
    wanted = HOME / "packages.txt"
    wanted.write_text(PACKAGES)
    subprocess.run(
        [sys.executable, "-m", "pip", "install", "--quiet", "--no-cache-dir", "--no-deps"]
        + ["--disable-pip-version-check", "--only-binary", ":all:", "--require-hashes"]
        + ["--target", str(HOME / "packages"), "-r", str(wanted)],
        check=True,
        stdout=subprocess.DEVNULL,
    )


def cut(source, start, length):
    """`length` seconds of a recording: one voice track of 16-bit samples behind a short header."""
    first = 44 + start * RATE * 2
    return fetch(source, {"Range": f"bytes={first}-{first + length * RATE * 2 - 1}"})


def recording():
    (HOME / "meeting.raw").write_bytes(cut(RECORDING, FROM, LENGTH))


def transcript():
    """What was really said in those 10 minutes: every word with its times and who said it."""
    archive, words = zipfile.ZipFile(io.BytesIO(fetch(TRANSCRIPT))), []
    for who in "ABCD":
        root = xml.etree.ElementTree.fromstring(archive.read(f"words/{MEETING}.{who}.words.xml"))
        for word in root.iter("w"):
            # Not punctuation, and not words that somebody broke off.
            if word.get("punc") or word.get("trunc") or not word.get("starttime"):
                continue
            start, end = (float(word.get(key)) - FROM for key in ("starttime", "endtime"))
            if start >= 0 and end <= LENGTH:
                words.append({"start": start, "end": end, "who": who, "text": word.text})
    words.sort(key=lambda word: word["start"])
    for word in words:
        word["alone"] = not any(
            other["who"] != word["who"]
            and other["start"] < word["end"]
            and other["end"] > word["start"]
            for other in words
        )
    (HOME / "words.json").write_text(json.dumps(words))


def in_turn(*jobs):
    for job in jobs:
        job()


def prepare(models, *more):
    """Gets everything, three things at a time. `more` is what else to get in the same way."""
    HOME.mkdir()
    with concurrent.futures.ThreadPoolExecutor(3) as pool:
        jobs = [pool.submit(unpack, name, source) for name, source in models.items()]
        jobs += [pool.submit(packages), pool.submit(save, "vad.onnx", VAD)]
        jobs += [pool.submit(*job) for job in more]
        for job in concurrent.futures.as_completed(jobs):
            job.result()


# ---- The stages, each in its own process ----


def tell(**fact):
    print(json.dumps(fact), flush=True)


def sound(name="meeting"):
    import numpy as np

    samples = np.fromfile(HOME / f"{name}.raw", dtype="<i2").astype(np.float32)
    # As loud as a browser would make it. The microphone on the table was set very low.
    return samples * (0.9 / np.abs(samples).max())


def detector():
    import sherpa_onnx

    config = sherpa_onnx.VadModelConfig()
    config.silero_vad.model = str(HOME / "vad.onnx")
    config.silero_vad.max_speech_duration = 25
    config.sample_rate = RATE
    return sherpa_onnx.VoiceActivityDetector(config, buffer_size_in_seconds=LENGTH)


def parts(start, samples, longest=30 * RATE):
    """The pieces that speech ending just now gives. Cuts what is still longer than 30 seconds, where it is quietest in the last 5 of them."""
    import numpy as np

    while len(samples) > longest:
        frames = samples[longest - 5 * RATE : longest].reshape(-1, RATE // 50)
        cut = longest - 5 * RATE + int((frames**2).sum(axis=1).argmin()) * (RATE // 50)
        yield start, samples[:cut]
        start, samples = start + cut, samples[cut:]
    yield start, np.ascontiguousarray(samples)


def finished(vad):
    import numpy as np

    while not vad.empty():
        front = vad.front
        start, samples = front.start, np.array(front.samples, dtype=np.float32)
        vad.pop()
        for at, part in parts(start, samples):
            yield at, part, start + len(samples)


def recogniser(name, threads):
    import sherpa_onnx

    folder, make = HOME / name, sherpa_onnx.OfflineRecognizer
    common = {"num_threads": threads}

    def file(pattern):
        (found,) = folder.glob(pattern)
        return str(found)

    if name.startswith("parakeet"):
        return make.from_transducer(
            encoder=file("encoder.int8.onnx"),
            decoder=file("decoder.int8.onnx"),
            joiner=file("joiner.int8.onnx"),
            tokens=file("tokens.txt"),
            model_type="nemo_transducer",
            **common,
        )
    if name.startswith("moonshine"):
        return make.from_moonshine_v2(
            encoder=file("encoder_model.ort"),
            decoder=file("decoder_model_merged.ort"),
            tokens=file("tokens.txt"),
            **common,
        )
    return make.from_whisper(
        encoder=file("*-encoder.int8.onnx"),
        decoder=file("*-decoder.int8.onnx"),
        tokens=file("*-tokens.txt"),
        language="en",
        **common,
    )


def write(model, samples):
    stream = model.create_stream()
    stream.accept_waveform(RATE, samples)
    began = time.monotonic()
    model.decode_stream(stream)
    return stream.result.text, time.monotonic() - began


def stage_pieces(name="meeting"):
    samples, vad = sound(name), detector()
    began, found = time.monotonic(), []
    for at in range(0, len(samples), 512):
        vad.accept_waveform(samples[at : at + 512])
        found += finished(vad)
    vad.flush()
    found += finished(vad)
    pieces = [(at / RATE, (at + len(part)) / RATE, end / RATE) for at, part, end in found]
    tell(pieces=pieces, seconds=time.monotonic() - began)


def stage_write(name, threads, pieces, heard="meeting"):
    samples, model = sound(heard), recogniser(name, int(threads))
    write(model, samples[: 3 * RATE])
    for start, end, _ in json.loads(pieces):
        text, seconds = write(model, samples[round(start * RATE) : round(end * RATE)])
        tell(start=start, end=end, seconds=seconds, text=text)


def stage_live():
    """The busiest minute at the speed of a real meeting: one thread listens, another writes."""
    import queue

    samples, vad, waiting = sound(), detector(), queue.Queue()
    model = recogniser("parakeet-v2", 3)
    write(model, samples[: 3 * RATE])
    first, last = (at * RATE for at in LIVE)
    began = time.monotonic()

    def writer():
        while (piece := waiting.get()) is not None:
            start, part, _ = piece
            write(model, part)
            tell(wait=time.monotonic() - began - (start + len(part)) / RATE)

    thread = threading.Thread(target=writer)
    thread.start()
    for at in range(0, last - first, 1600):
        time.sleep(max(0, began + (at + 1600) / RATE - time.monotonic()))
        vad.accept_waveform(samples[first + at : first + at + 1600])
        for piece in finished(vad):
            waiting.put(piece)
    vad.flush()
    for piece in finished(vad):
        waiting.put(piece)
    waiting.put(None)
    thread.join()


def stage_speakers():
    import sherpa_onnx as so

    samples = sound()
    # Told how many people there are, it does better, and that needs no threshold. Steps of 2.5
    # seconds take less than half the time of the usual 1, and were no worse here.
    for people in (4, -1):
        config = so.OfflineSpeakerDiarizationConfig(
            segmentation=so.OfflineSpeakerSegmentationModelConfig(
                pyannote=so.OfflineSpeakerSegmentationPyannoteModelConfig(
                    model=str(HOME / "segmentation" / "model.int8.onnx"),
                    window_shift_ratio=0.25,
                ),
                num_threads=3,
            ),
            embedding=so.SpeakerEmbeddingExtractorConfig(
                model=str(HOME / "voices.onnx"), num_threads=3
            ),
            clustering=so.FastClusteringConfig(num_clusters=people, threshold=0.9),
        )
        maker = so.OfflineSpeakerDiarization(config)
        began, first, told = time.monotonic(), None, 0.0

        def progress(done, total):
            # It is first called when the search for changes of speaker is over.
            nonlocal first, told
            now = time.monotonic()
            first = first or now
            if done and now - told > 2:
                told = now
                tell(people=people, guess=first - began + (now - first) * total / done)
            return 0

        found = maker.process(samples, callback=progress).sort_by_start_time()
        tell(
            people=people,
            seconds=time.monotonic() - began,
            found=[(part.start, part.end, part.speaker) for part in found],
        )


# ---- Running them and watching the computer ----


def read_number(path):
    try:
        return int(Path(path).read_text())
    except (OSError, ValueError):
        return None


def degrees():
    zones = [read_number(p / "temp") for p in Path("/sys/class/thermal").glob("thermal_zone*")]
    return max((zone / 1000 for zone in zones if zone), default=None)


def kilobytes(path, field):
    try:
        for line in Path(path).read_text().splitlines():
            if line.startswith(field):
                return int(line.split()[1])
    except OSError:
        pass
    return 0


class Watch:
    """Looks every second at heat, free memory and the running stage, and ends the test when a
    limit is reached. What was measured until then is still printed."""

    def __init__(self):
        self.child = self.why = None
        self.warmest, self.most, self.clock = 0.0, {}, []
        self.full_clock = read_number("/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq")
        self.look()
        threading.Thread(target=self.run, daemon=True).start()

    def run(self):
        while not self.why:
            time.sleep(1)
            self.look()

    def look(self):
        heat = degrees() or 0
        free = kilobytes("/proc/meminfo", "MemAvailable:") // 1024
        self.warmest = max(self.warmest, heat)
        if heat > MOST_DEGREES:
            self.why = f"the processor reached {heat:.0f} C"
        elif free < LEAST_FREE_MB:
            self.why = f"only {free} MB of memory were left for other programs"
        child = self.child
        if child:
            name, process = child
            used = kilobytes(f"/proc/{process.pid}/status", "VmHWM:") // 1024
            self.most[name] = max(self.most.get(name, 0), used)
            clock = read_number("/sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq")
            if clock and self.full_clock:
                self.clock.append(clock / self.full_clock)
            if used > MOST_MEMORY_MB:
                self.why = f"{name} took {used} MB of memory"
            if self.why:
                process.kill()
        elif self.why:
            # Still downloading: nothing measured that would be worth printing.
            print(f"Stopped before measuring: {self.why}.", flush=True)
            os._exit(3)


def stage(watch, name, limit, *words, script=__file__):
    """Runs one stage and returns the facts it told. After `limit` seconds it is ended."""
    if watch.why or limit <= 5:
        return []
    say(f"\n{name}" + (f", {words[2]} threads" if words[0] == "write" else ""))
    process = subprocess.Popen(
        [sys.executable, script, *words],
        stdout=subprocess.PIPE,
        text=True,
        env={**os.environ, "PYTHONPATH": str(HOME / "packages")},
    )
    timer = threading.Timer(limit, process.kill)
    timer.start()
    watch.child = name, process
    facts = []
    for line in process.stdout:
        try:
            facts.append(json.loads(line))
        except ValueError:  # Cut off in the middle.
            pass
    code = process.wait()
    watch.child = None
    timer.cancel()
    if code not in (0, -signal.SIGKILL):
        print(f"{name} failed with code {code}.")
    return facts


def deal(pieces):
    """Gives each number of threads its share of the pieces, with long and short ones alike, in an
    order that says something about the whole meeting wherever it is cut off."""
    turns = [threads for threads, share in THREADS.items() for _ in range(share)]
    random.Random(1).shuffle(turns)
    hands = {threads: [] for threads in THREADS}
    for i, piece in enumerate(sorted(pieces, key=lambda piece: piece[0] - piece[1])):
        hands[turns[i % len(turns)]].append(piece)
    for hand in hands.values():
        random.Random(2).shuffle(hand)
    return hands


def middle(word):
    return (word["start"] + word["end"]) / 2


def hundred(part, whole):
    return f"{100 * part / whole:.0f}" if whole else "?"


def report_model(name, facts, pieces, words, lost, watch):
    if not facts:
        return [f"{name}: not measured"]
    rates, notes = {}, []
    for threads in sorted(facts):
        done = facts[threads]
        if done:
            heard = sum(piece["end"] - piece["start"] for piece in done)
            rates[threads] = sum(piece["seconds"] for piece in done) / heard
            notes.append(f"{60 * rates[threads]:.0f} s with {threads} threads ({heard:.0f} s tried)")
    every = [piece for done in facts.values() for piece in done]
    counts = [
        score.compare(
            [word for word in words if piece["start"] <= middle(word) < piece["end"]], piece["text"]
        )
        for piece in every
    ]
    total = {key: sum(count[key] for count in counts) for key in counts[0]}
    waits = ", ".join(
        f"{score.longest_wait(pieces, rate):.0f} s with {threads}" for threads, rate in rates.items()
    )
    # Words outside every piece were never given to the model.
    wrong = 100 * (total["errors"] / max(1, total["words"]) * (1 - lost) + lost)
    return [
        f"{name}: 1 minute of speech takes " + ", ".join(notes),
        f"  text comes at most {waits} after its piece ended (worked out)",
        f"  wrong words in 100: {wrong:.0f}; where one person speaks alone, missed or wrong: "
        f"{hundred(total['alone_wrong'], total['alone'])}",
        f"  most memory {watch.most.get(name, 0)} MB; {len(every)} of {len(pieces)} pieces done",
    ]


def report_speakers(facts, words, watch):
    if not facts:
        return ["Speakers: not measured"]
    lines = [f"Speakers (3 threads, most memory {watch.most.get('speakers', 0)} MB):"]
    for people, title in ((4, "told that there are 4"), (-1, "number of people not given")):
        mine = [fact for fact in facts if fact["people"] == people]
        if not mine:
            continue
        last = mine[-1]
        if "found" not in last:
            lines.append(f"  {title}: not finished; it would take about {last['guess']:.0f} s")
            continue
        got = score.speakers(words, last["found"], LENGTH)
        lines.append(
            f"  {title}: {last['seconds']:.0f} s for {LENGTH // 60} minutes; found {got['found']} "
            f"people; speaking time wrong {100 * got['time_wrong']:.0f}%, words given to the wrong "
            f"person or nobody {100 * got['words_wrong']:.0f} in 100"
        )
    return lines


def report_computer(watch, start_heat, began, downloaded):
    if start_heat is None:
        print("Heat: this computer doesn't tell")
    else:
        print(f"Heat: {start_heat:.0f} C before, {watch.warmest:.0f} C at most, {degrees():.0f} C after")
    if watch.clock:
        slow = sum(clock < 0.95 for clock in watch.clock)
        print(f"Processor below full speed: {hundred(slow, len(watch.clock))}% of the time")
    print(f"Took {(time.monotonic() - began) / 60:.0f} minutes, {downloaded / 60:.1f} of them downloading")
    if watch.why:
        print(f"Stopped early: {watch.why}.")
    return 3 if watch.why else 0


def main():
    began = time.monotonic()
    minutes = int(os.environ.get("MINUTES", "15"))
    os.nice(19)
    watch = Watch()
    start_heat = degrees()
    say("Downloading")
    prepare(
        MODELS,
        (unpack, "segmentation", SEGMENTATION),
        (save, "voices.onnx", VOICES),
        (in_turn, recording, transcript),
    )
    downloaded = time.monotonic() - began
    words = json.loads((HOME / "words.json").read_text())

    listened = stage(watch, "vad", 120, "pieces")
    if not listened:
        print(f"Stopped before measuring: {watch.why or 'no pieces were found'}.")
        return 3
    pieces = [tuple(piece) for piece in listened[0]["pieces"]]
    speech = sum(end - start for start, end, _ in pieces)
    lost = [w for w in words if not any(start <= middle(w) < end for start, end, _ in pieces)]
    lost = sum(len(score.normal(w["text"])) for w in lost) / sum(
        len(score.normal(w["text"])) for w in words
    )

    results = {}
    for name, seconds in STAGES:
        ends = min(began + minutes * 60, time.monotonic() + seconds * minutes / 15)
        if name in MODELS:
            results[name], shares = {}, sum(THREADS.values())
            for threads, hand in deal(pieces).items():
                left = ends - time.monotonic()
                limit = left * THREADS[threads] / shares
                shares -= THREADS[threads]
                facts = stage(watch, name, limit, "write", name, str(threads), json.dumps(hand))
                if facts:
                    results[name][threads] = facts
        else:
            results[name] = stage(watch, name, ends - time.monotonic(), name)

    print("sherpa-onnx 2.0.4; 10 minutes of a public meeting, 4 people, 1 microphone on the table")
    print(
        f"  {len(pieces)} pieces, {speech:.0f} s of speech; finding them took "
        f"{listened[0]['seconds']:.0f} s and missed {100 * lost:.0f} words in 100"
    )
    for name, _ in STAGES:
        if name in MODELS:
            lines = report_model(name, results[name], pieces, words, lost, watch)
        elif name == "speakers":
            lines = report_speakers(results[name], words, watch)
        else:
            waits = [fact["wait"] for fact in results[name]]
            lines = ["While the meeting runs: not measured"]
            if waits:
                lines = [
                    "While the meeting runs (parakeet-v2, 3 threads, its busiest minute for real): "
                    f"text at most {max(waits):.1f} s after its piece ended, {len(waits)} pieces"
                ]
        print("\n".join(lines))
    return report_computer(watch, start_heat, began, downloaded)


if __name__ == "__main__":
    if len(sys.argv) > 1:
        globals()[f"stage_{sys.argv[1]}"](*sys.argv[2:])
    else:
        sys.exit(main())
