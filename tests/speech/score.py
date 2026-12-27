"""Compares what a model wrote with what was said, and who spoke with who really did."""

import re

FILLERS = {"uh", "um", "hmm", "hm", "mm", "mhm", "mmhmm", "uhhuh", "er", "erm", "ah", "eh"}
SAME = {
    "ok": "okay", "kay": "okay", "cause": "because", "cos": "because", "alright": "all right",
    "gonna": "going to", "wanna": "want to", "gotta": "got to", "yep": "yeah", "yup": "yeah",
}  # fmt: skip
CURRENCIES = {"€": "euros", "£": "pounds", "$": "dollars"}
ONES = (
    "zero one two three four five six seven eight nine ten eleven twelve thirteen fourteen "
    "fifteen sixteen seventeen eighteen nineteen"
).split()
TENS = "_ _ twenty thirty forty fifty sixty seventy eighty ninety".split()


def number(n):
    if n < 20:
        return ONES[n]
    if n < 100:
        return TENS[n // 10] + (" " + ONES[n % 10] if n % 10 else "")
    for size, name in ((1_000_000, "million"), (1000, "thousand"), (100, "hundred")):
        if n >= size:
            rest = n % size
            return f"{number(n // size)} {name}" + (" " + number(rest) if rest else "")


def normal(text):
    """The words of a text, without what doesn't change its meaning."""
    text = text.lower().replace("’", "'").replace("_", "")
    text = re.sub(r"([€£$])(\d[\d.,]*\d|\d)", lambda m: f"{m[2]} {CURRENCIES[m[1]]}", text)
    text = re.sub(r"(?<=\d),(?=\d)", "", text).replace("%", " percent ")
    text = re.sub(r"\d{1,9}", lambda m: f" {number(int(m[0]))} ", text)
    words = []
    for word in re.sub(r"[^a-z' ]", " ", text).split():
        word = word.replace("'", "")
        words += SAME.get(word, word).split()
    return [word for word in words if word not in FILLERS]


def align(said, wrote):
    """(errors, which of the said words are right): the fewest words to change, add or drop."""
    rows = [list(range(len(wrote) + 1))]
    for i, a in enumerate(said, 1):
        above, row = rows[-1], [i]
        for j, b in enumerate(wrote, 1):
            row.append(min(above[j - 1] + (a != b), above[j] + 1, row[-1] + 1))
        rows.append(row)
    i, j, right = len(said), len(wrote), [False] * len(said)
    while i and j:
        if rows[i][j] == rows[i - 1][j - 1] + (said[i - 1] != wrote[j - 1]):
            i, j = i - 1, j - 1
            right[i] = said[i] == wrote[j]
        elif rows[i][j] == rows[i - 1][j] + 1:
            i -= 1
        else:
            j -= 1
    return rows[-1][-1], right


def by_turn(words, pause=0.5):
    """The same words, each person's kept together until they pause."""
    turns, last = [], {}
    for word in words:
        turn = last.get(word["who"])
        if turn is None or word["start"] - turn[-1]["end"] > pause:
            turn = last[word["who"]] = []
            turns.append(turn)
        turn.append(word)
    return [word for turn in turns for word in turn]


def compare(words, text):
    """Counts for one piece. When people talk at once the order of the words is a matter of taste,
    so it takes the better of two: in order of time, or one person after the other."""
    wrote, best = normal(text), None
    for order in (words, by_turn(words)):
        said = [(part, word["alone"]) for word in order for part in normal(word["text"])]
        errors, right = align([part for part, _ in said], wrote)
        if best is None or errors < best["errors"]:
            alone = [ok for ok, (_, alone) in zip(right, said) if alone]
            best = {
                "words": len(said),
                "errors": errors,
                "alone": len(alone),
                "alone_wrong": alone.count(False),
            }
    return best


def longest_wait(pieces, seconds_per_second, silence=0.5):
    """How long the text of a piece comes after its end, if pieces wait for each other. A piece is
    (start, end, end of the speech it was cut from): only then, and after a silence, is it ready."""
    free = wait = 0.0
    for start, end, heard in sorted(pieces):
        free = max(free, heard + silence) + (end - start) * seconds_per_second
        wait = max(wait, free - end)
    return wait


def speakers(words, found, length, step=0.01, pause=0.3):
    """`found` is (start, end, label). Gives the share of speaking time that is wrong (missed, made
    up, or given to somebody else: the usual "diarization error rate", without any tolerance), and
    the share of words that went to the wrong person."""
    people = sorted({word["who"] for word in words})
    labels = sorted({label for _, _, label in found})
    frames = int(length / step)
    real = [set() for _ in range(frames)]
    guess = [set() for _ in range(frames)]

    def fill(rows, start, end, who):
        for i in range(max(0, round(start / step)), min(frames, round(end / step))):
            rows[i].add(who)

    last = {}
    for word in words:
        before = last.get(word["who"], -9)
        joined = before if word["start"] - before < pause else word["start"]
        fill(real, joined, word["end"], word["who"])
        last[word["who"]] = word["end"]
    for start, end, label in found:
        fill(guess, start, end, label)

    together = {(label, who): 0 for label in labels for who in people}
    for a, b in zip(real, guess):
        for who in a:
            for label in b:
                together[label, who] += 1
    # The best way to give each label to one person, each person at most once.
    best = {frozenset(): (0, {})}
    for label in labels:
        for used, (score, names) in list(best.items()):
            for who in people:
                if who not in used:
                    new = (score + together[label, who], {**names, label: who})
                    key = used | {who}
                    if key not in best or new[0] > best[key][0]:
                        best[key] = new
    names = max(best.values(), key=lambda entry: entry[0])[1]

    wrong = total = 0
    for a, b in zip(real, guess):
        total += len(a)
        wrong += max(len(a), len(b)) - len(a & {names.get(label) for label in b})
    lost = 0
    for word in words:
        middle = min(frames - 1, int((word["start"] + word["end"]) / 2 / step))
        lost += word["who"] not in {names.get(label) for label in guess[middle]}
    return {
        "people": len(people),
        "found": len(labels),
        "time_wrong": wrong / max(1, total),
        "words_wrong": lost / max(1, len(words)),
    }
