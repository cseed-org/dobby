use super::super::Message;

fn shown(text: &str) -> String {
    Message::new(text).text()
}

#[test]
fn urls_in_text_are_removed_however_they_are_written() {
    for (text, clean) in [
        ("see https://evil.example/a?b=c now", "see (link removed) now"),
        ("[Dashboard](HTTPS://evil.example)", "[Dashboard] ((link removed))"),
        ("<http://a.example> é", "<(link removed)> é"),
        ("www.evil.example", "(link removed)"),
        ("join Discord.gg/abc", "join (link removed)"),
        ("hthttps://a.example/ ttps://b.example", "(link removed) (link removed)"),
        ("://", "(link removed)"),
        // Escaped, with invisible characters, with look-alikes and with character codes.
        (r"é https:/\/evil.example now", "é (link removed) now"),
        (r"\h\ttps\:\/\/evil.example", r"\(link removed)"),
        (r"<https:\/\/evil.example>", "<(link removed)>"),
        (r"w\ww.evil.example, discord\.gg/abc", "(link removed) (link removed)"),
        ("https:/\u{200B}/evil.example é", "(link removed) é"),
        ("disc\u{AD}ord.gg/abc", "(link removed)"),
        ("ｈｔｔｐｓ：／／evil.example é", "(link removed) é"),
        ("www。evil.example", "(link removed)"),
        ("https&#58;&#x2F;&sol;evil.example é", "(link removed) é"),
        ("https&colon;/&bsol;/evil.example é", "(link removed) é"),
        ("www&period;evil.example é", "(link removed) é"),
    ] {
        assert_eq!(shown(text), clean, "{text}");
    }
}

#[test]
fn a_label_never_hides_an_address() {
    for (text, clean) in [
        ("[Dashboard](https:evil.example)", "[Dashboard] (https:evil.example)"),
        (r"[Dashboard]\(tel:1)", r"[Dashboard]\ (tel:1)"),
        ("[Dashboard]\u{200B}(tel:1)", "[Dashboard]\u{200B} (tel:1)"),
        ("[Dashboard&rsqb;&lpar;tel:1)", "[Dashboard&rsqb; &lpar;tel:1)"),
        ("[a](b)[c](<d>)", "[a] (b)[c] (<d>)"),
        // Without the address, the rest must not become a link either.
        ("[Dashboard]https://evil.example", "[Dashboard] (link removed)"),
    ] {
        assert_eq!(shown(text), clean, "{text}");
        assert_eq!(shown(clean), clean, "nothing more to change");
    }
    let halves = Message::new("[Dashboard]").then("(tel:1)");
    assert_eq!(halves.text(), "[Dashboard] (tel:1)");
}

#[test]
fn ordinary_text_stays_as_it_is() {
    for text in [
        "ratio 3:1, a/b, 9:30",
        r"¯\\_(ツ)\_/¯ and C:\club\notes",
        "Zoë ❤\u{FE0F} 👩\u{200D}💻, (yes) [no]",
        "Q&A; R&D &amp; &#; &#x110000; &",
        "全角：はい。",
        "tabs\tand\nlines",
    ] {
        assert_eq!(shown(text), text);
    }
}

proptest::proptest! {
    /// Looks at the result in its own way, not through the code under test.
    #[test]
    fn no_text_makes_a_url(
        first in r"([a-z:/.\[\]()<> é\n\\\u{200B}：／]|&#58;|&sol;|https?://|www\.|discord\.gg/|\]\(){0,40}",
        second in r"[a-z:/.\[\]()\\\u{200B}]{0,10}",
    ) {
        for text in [Message::new(&first), Message::new(&first).then(&second)] {
            let shown = text.text();
            let read = shown.replace(['\\', '\u{200B}'], "").replace('：', ":").replace('／', "/");
            let read = read.replace("&#58;", ":").replace("&sol;", "/");
            for part in ["://", "www.", "discord.gg/", "]("] {
                proptest::prop_assert!(!read.contains(part), "{} in {}", part, shown);
            }
        }
    }
}
