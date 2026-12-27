//! The welcome for new officers: its form, and the message as it looks in Discord.

use super::forms::Fields;
use dobby_app::features::onboarding::{OnboardingLink, Welcome};
use maud::{Markup, html};

/// What is in the two fields, a line for each step and link.
pub struct Typed {
    steps: String,
    links: String,
}

impl Typed {
    pub fn of(fields: &Fields) -> Self {
        Self { steps: fields.get("steps").into(), links: fields.get("links").into() }
    }

    fn saved(welcome: &Welcome) -> Self {
        let links = welcome.links.iter().map(|link| format!("{} {}", link.label, link.url));
        Self { steps: welcome.steps.join("\n"), links: links.collect::<Vec<_>>().join("\n") }
    }

    /// Whether it can be used is for [`Welcome::changes`] to say.
    pub fn welcome(&self) -> Welcome {
        Welcome {
            steps: filled(&self.steps).map(str::to_owned).collect(),
            links: filled(&self.links)
                .map(|line| {
                    let (label, url) = line.rsplit_once(char::is_whitespace).unwrap_or(("", line));
                    OnboardingLink { label: label.trim().into(), url: url.into() }
                })
                .collect(),
        }
    }
}

fn filled(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim).filter(|line| !line.is_empty())
}

/// `typed` is what was refused, so that nobody has to type it again.
pub fn form(saved: &Welcome, typed: Option<&Fields>) -> Markup {
    let from_saved = Typed::saved(saved);
    let typed = typed.map(Typed::of);
    let shown = typed.as_ref().unwrap_or(&from_saved);
    html! {
        p class="quiet" {
            "Dobby sends it once, by DM, to each officer who is new on the dashboard."
        }
        // HTML drops the first line break in a textarea.
        label {
            "What to do first, one step a line. Dobby numbers them"
            textarea name="steps" rows="6" { "\n" (shown.steps) }
        }
        label {
            "Links, one a line: a name, then the address, such as Handbook https://example.org/handbook"
            textarea name="links" rows="4" { "\n" (shown.links) }
        }
        h4 { "How the saved one arrives" }
        @for part in saved.preview().split() { div class="dm" { (as_in_discord(&part.text())) } }
        p class="quiet" {
            "Dobby fills in what is in brackets. Someone without a team doesn't get the part about teams."
        }
    }
}

enum Piece<'a> {
    Plain(&'a str),
    Bold(&'a str),
    Code(&'a str),
    Link(&'a str, &'a str),
}

/// What Dobby's own messages use of Discord's formatting. Anything else stays as it was typed.
fn as_in_discord(text: &str) -> Markup {
    html! {
        @for piece in pieces(text) {
            @match piece {
                Piece::Plain(text) => (text),
                Piece::Bold(text) => strong { (text) },
                Piece::Code(text) => code { (text) },
                Piece::Link(label, url) => a href=(url) target="_blank" rel="noopener" { (label) },
            }
        }
    }
}

fn pieces(text: &str) -> Vec<Piece<'_>> {
    let mut found = Vec::new();
    let (mut rest, mut from) = (text, 0);
    while let Some(at) = rest[from..].find(['*', '`', '[']).map(|at| from + at) {
        let tail = &rest[at..];
        let piece = between(tail, "**")
            .map(|(text, length)| (Piece::Bold(text), length))
            .or_else(|| between(tail, "`").map(|(text, length)| (Piece::Code(text), length)))
            .or_else(|| link(tail));
        if let Some((piece, length)) = piece {
            found.extend([Piece::Plain(&rest[..at]), piece]);
            (rest, from) = (&rest[at + length..], 0);
        } else {
            from = at + 1;
        }
    }
    found.push(Piece::Plain(rest));
    found
}

/// The text between two marks at the start, and how long it is with them.
fn between<'a>(text: &'a str, mark: &str) -> Option<(&'a str, usize)> {
    let inner = text.strip_prefix(mark)?;
    let end = inner.find(mark).filter(|end| *end > 0)?;
    Some((&inner[..end], end + 2 * mark.len()))
}

/// `[label](<https://…>)`, as Dobby writes them.
fn link(text: &str) -> Option<(Piece<'_>, usize)> {
    let (label, rest) = text.strip_prefix('[')?.split_once("](<")?;
    let (url, _) = rest.split_once(">)")?;
    let is_one = !label.contains(['[', ']', '\n']) && url.starts_with("https://");
    is_one.then_some((Piece::Link(label, url), "[](<>)".len() + label.len() + url.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dobbys_formatting_looks_as_in_discord_and_the_rest_as_typed() {
        for (text, html) in [
            ("**To start** send `/help` é", "<strong>To start</strong> send <code>/help</code> é"),
            (
                "[Hand <b>book](<https://a.example/x?y=1&z=2>).",
                "<a href=\"https://a.example/x?y=1&amp;z=2\" target=\"_blank\" rel=\"noopener\">\
                 Hand &lt;b&gt;book</a>.",
            ),
            ("[x](<javascript:alert(1)>)", "[x](&lt;javascript:alert(1)&gt;)"),
            ("5 * 3 ** `` [a] <i>", "5 * 3 ** `` [a] &lt;i&gt;"),
        ] {
            assert_eq!(as_in_discord(text).into_string(), html);
        }
    }

    #[test]
    fn each_line_is_a_step_or_a_link() {
        let typed = Typed {
            steps: " Say hello \r\n\r\nBring cookies".into(),
            links: "Our handbook  https://a.example\nhttps://no.name.example".into(),
        };
        let welcome = typed.welcome();
        assert_eq!(welcome.steps, ["Say hello", "Bring cookies"]);
        let links: Vec<_> = welcome.links.iter().map(|link| (&*link.label, &*link.url)).collect();
        assert_eq!(links, [("Our handbook", "https://a.example"), ("", "https://no.name.example")]);
    }
}
