"""python -m unittest discover tests/speech"""

import unittest

import score


def word(start, text, who="A", alone=True, length=0.5):
    return {"start": start, "end": start + length, "text": text, "who": who, "alone": alone}


class Score(unittest.TestCase):
    def test_writing_differently_is_not_an_error(self):
        self.assertEqual(
            score.normal("Um, it's €25 for a T_V_, OK? 1,250 or 50%."),
            score.normal("its twenty five Euros for a TV okay one thousand two hundred fifty or fifty percent"),
        )

    def test_it_counts_changed_added_and_dropped_words(self):
        self.assertEqual(score.align("a b c d".split(), "a x c d".split()), (1, [True, False, True, True]))
        self.assertEqual(score.align("a b c".split(), "a c".split()), (1, [True, False, True]))
        self.assertEqual(score.align(["a"], ["a", "b", "c"]), (2, [True]))
        self.assertEqual(score.align([], ["a"]), (1, []))
        self.assertEqual(score.align(["a"], []), (1, [False]))

    def test_people_talking_at_once_may_be_written_one_after_the_other(self):
        words = [word(0, "we"), word(0.2, "yes", "B", False), word(0.6, "should", alone=False), word(1.2, "go")]
        for text in ("we yes should go", "we should go yes"):
            self.assertEqual(score.compare(words, text)["errors"], 0, text)
        got = score.compare(words, "we should stop")
        self.assertEqual((got["words"], got["errors"], got["alone"], got["alone_wrong"]), (4, 2, 2, 1))

    def test_pieces_wait_for_each_other(self):
        self.assertAlmostEqual(score.longest_wait([(0, 10, 10)], 0.5), 5.5)
        self.assertAlmostEqual(score.longest_wait([(0, 10, 10), (10, 20, 20)], 2), 30.5)
        self.assertAlmostEqual(score.longest_wait([(0, 10, 15), (10, 15, 15)], 0.1), 6.5)

    def test_speakers_are_matched_whatever_they_are_called(self):
        words = [word(0, "a", length=1), word(1, "b", "B", length=1)]
        right = score.speakers(words, [(0, 1, 7), (1, 2, 3)], 2)
        self.assertEqual((right["time_wrong"], right["words_wrong"], right["found"]), (0, 0, 2))
        one = score.speakers(words, [(0, 2, 0)], 2)
        self.assertEqual((one["time_wrong"], one["words_wrong"], one["found"]), (0.5, 0.5, 1))
        nothing = score.speakers(words, [], 2)
        self.assertEqual((nothing["time_wrong"], nothing["words_wrong"]), (1, 1))


if __name__ == "__main__":
    unittest.main()
