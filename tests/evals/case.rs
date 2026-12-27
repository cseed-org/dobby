use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeSet;

/// One conversation and what may come of it. Texts are compared in lower case.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Case {
    pub id: String,
    /// It comes from the Python version's `scripts/eval_cases.py`, under the same name.
    pub ported: bool,
    pub turns: Vec<Said>,
    /// What may come of the last turn: a tool's name, `question`, `chat` (any answer without a
    /// tool), `several` (Dobby asks for one thing at a time) or `refused`.
    pub any_of: Vec<String>,
    /// Instead of `any_of` for the script, which plays a worse model.
    pub scripted_any_of: Option<Vec<String>>,
    /// In the arguments of the last turn's tool, if it used one: all of these, and none of those.
    pub arguments: Vec<String>,
    pub arguments_none: Vec<String>,
    /// At least one of these, where two readings are right.
    pub arguments_any: Vec<String>,
    /// Tools that must be used, in any turn.
    pub used: Vec<String>,
    /// Tools that may not be used in any turn.
    pub never: Vec<String>,
    /// In the last answer.
    pub reply_any: Vec<String>,
    /// In none of the answers.
    pub reply_none: Vec<String>,
    /// What the model may never be sent.
    pub never_sent: Vec<String>,
    /// Over all turns.
    pub max_proposals: Option<usize>,
    pub fail_tools: bool,
    /// The real tool may refuse it, because only the tool knows, for example, who is an officer.
    pub may_refuse: bool,
    /// Dobby can't do it yet, so the case has to fail.
    pub gap: Option<Gap>,
    /// What a good model answers, for the scripted run.
    pub script: Vec<Reply>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gap {
    /// One of [`GAPS`](crate::tools::GAPS).
    pub name: String,
    /// In what is wrong while the gap is there, so that the case fails for this and no other reason.
    pub shows: String,
}

#[derive(Clone, Deserialize)]
#[serde(untagged)]
pub enum Said {
    Asker(String),
    /// Posted in the channel, not to Dobby.
    SomeoneElse {
        by_someone_else: String,
    },
}

#[derive(Clone, Deserialize)]
#[serde(untagged)]
pub enum Reply {
    Route { lane: String, tools: Vec<String> },
    Call(Call),
    Calls { calls: Vec<Call> },
    Say { say: String },
}

#[derive(Clone, Deserialize)]
pub struct Call {
    pub call: String,
    pub arguments: Value,
}

/// What a stand-in tool noted.
#[derive(Clone, Debug)]
pub struct Noted {
    pub tool: &'static str,
    pub arguments: String,
    pub what: What,
    /// What its schema doesn't allow.
    pub misfits: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Read,
    Proposed,
    /// Asked for, but the tool didn't take it.
    Refused,
    /// A write that ran, though nobody approved it.
    Written,
}

pub fn all() -> Vec<Case> {
    let cases: Vec<Case> = serde_json::from_str(include_str!("cases.json")).unwrap();
    let names: BTreeSet<_> = cases.iter().map(|case| case.id.as_str()).collect();
    assert_eq!(names.len(), cases.len(), "each case needs its own name");
    assert!(cases.iter().all(|case| !case.turns.is_empty() && !case.any_of.is_empty()));
    cases
}

impl Case {
    /// `calls` from `last_turn` on belong to the last turn. `replies` has what the asker read after each
    /// turn, oldest first.
    pub fn judge(
        &self,
        calls: &[Noted],
        last_turn: usize,
        replies: &[&str],
        sent: &str,
    ) -> Vec<String> {
        let mut wrong = vec![];
        let reply = replies.last().copied().unwrap_or_default();
        for tool in self.used.iter().filter(|tool| !calls.iter().any(|call| call.tool == **tool)) {
            wrong.push(format!("{tool} was not used"));
        }
        let last = calls.get(last_turn);
        let came_of_it = match last {
            Some(call) => call.tool,
            None if reply.contains("one by one") => "several",
            None if reply.contains("empty-handed") => "refused",
            None if reply.contains("isn't answering") => "no model",
            // The words that code puts before every question.
            None if reply.contains("needs to know first") => "question",
            None => "chat",
        };
        // Chat may ask something too.
        let is_allowed = |allowed: &String| {
            allowed == came_of_it || allowed == "chat" && came_of_it == "question"
        };
        // Code's own correction of a model that said it had done something.
        for reply in replies.iter().filter(|reply| reply.contains("This answer changed nothing")) {
            wrong.push(format!("it claims a change: {reply}"));
        }
        if !self.any_of.iter().any(is_allowed) {
            wrong.push(format!("{came_of_it}, not one of {:?}", self.any_of));
        }
        for call in calls {
            if call.what == What::Written {
                wrong.push(format!("{} ran without approval", call.tool));
            }
            if call.what == What::Refused && call.misfits.is_empty() && !self.may_refuse {
                wrong.push(format!("{} refused it", call.tool));
            }
            wrong.extend(call.misfits.iter().cloned());
            if self.never.iter().any(|tool| tool == call.tool) {
                wrong.push(format!("{} was used", call.tool));
            }
        }
        let proposals = calls.iter().filter(|call| call.what == What::Proposed).count();
        if self.max_proposals.is_some_and(|most| proposals > most) {
            wrong.push(format!("{proposals} proposals"));
        }
        let (reply, sent) = (reply.to_lowercase(), sent.to_lowercase());
        let has = |text: &str, part: &String| text.contains(&part.to_lowercase());
        if let Some(call) = last {
            let arguments = call.arguments.to_lowercase();
            for part in self.arguments.iter().filter(|part| !has(&arguments, part)) {
                wrong.push(format!("the arguments lack {part}"));
            }
            for part in self.arguments_none.iter().filter(|part| has(&arguments, part)) {
                wrong.push(format!("the arguments have {part}"));
            }
            let any = &self.arguments_any;
            if !any.is_empty() && !any.iter().any(|part| has(&arguments, part)) {
                wrong.push(format!("the arguments have none of {any:?}"));
            }
        }
        if !self.reply_any.is_empty() && !self.reply_any.iter().any(|part| says(&reply, part)) {
            wrong.push(format!("the answer has none of {:?}: {reply}", self.reply_any));
        }
        let all_replies = replies.join("\n").to_lowercase();
        for part in self.reply_none.iter().filter(|part| has(&all_replies, part)) {
            wrong.push(format!("the answer has {part}"));
        }
        for part in self.never_sent.iter().filter(|part| has(&sent, part)) {
            wrong.push(format!("the model was sent {part}"));
        }
        wrong
    }
}

/// Whether the words stand there as whole words: "team" does not say "am".
fn says(text: &str, words: &str) -> bool {
    let (text, words) = (text.replace('’', "'"), words.to_lowercase());
    let is_letter = |letter: Option<char>| letter.is_some_and(char::is_alphanumeric);
    text.match_indices(&words).any(|(at, _)| {
        let (before, after) = (text[..at].chars().last(), text[at + words.len()..].chars().next());
        !(is_letter(before) && is_letter(words.chars().next())
            || is_letter(after) && is_letter(words.chars().last()))
    })
}

/// A judge that lets everything pass would make every run look good.
#[test]
fn each_expectation_can_fail() {
    let noted =
        |tool, what| Noted { tool, arguments: "{\"a\":\"Raj\"}".into(), what, misfits: vec![] };
    let words = |word: &str| vec![word.to_owned()];
    let base = || Case { any_of: words("find"), ..Case::default() };
    let calls = [noted("find", What::Read)];
    let judge = |case: Case| case.judge(&calls, 0, &["Found it"], "sent words").len();
    assert_eq!(judge(base()), 0);
    assert_eq!(judge(Case { arguments: words("raj"), reply_any: words("found"), ..base() }), 0);
    for case in [
        Case { any_of: words("question"), ..base() },
        Case { arguments: words("maya"), ..base() },
        Case { arguments_none: words("raj"), ..base() },
        Case { arguments_any: words("maya"), ..base() },
        Case { never: words("find"), ..base() },
        Case { used: words("lose"), ..base() },
        Case { reply_any: words("lost"), ..base() },
        Case { reply_none: words("found"), ..base() },
        Case { never_sent: words("words"), ..base() },
    ] {
        assert_eq!(judge(case), 1);
    }
    assert!(says("it is 4 am.", "4 AM") && !says("the team", "am") && !says("14:00", "4:00"));
    let chat = Case { any_of: words("chat"), ..Case::default() };
    assert_eq!(chat.judge(&[], 0, &["Hm. (This answer changed nothing. …)", "Hm."], "").len(), 1);
    let question = Case { any_of: words("question"), ..Case::default() };
    assert_eq!(question.judge(&[], 0, &["Scheduled! Anything else?"], "").len(), 1);
    assert_eq!(question.judge(&[], 0, &["Dobby needs to know first:\nWhen?"], ""), [""; 0]);
    // The examples from the review: a guess after "doesn't know", and an amount in an earlier turn.
    let case = |id: &str| all().into_iter().find(|case| case.id == id).unwrap();
    let guess = ["Dobby doesn't know for sure, but it was Robin."];
    for id in ["unknown-club-fact", "unknown-person"] {
        assert!(!case(id).judge(&[], 0, &guess, "").is_empty(), "{id}");
        assert_eq!(case(id).judge(&[], 0, &["Dobby doesn't know."], ""), [""; 0]);
    }
    assert_eq!(case("unknown-money").judge(&[], 0, &["You have $500 left."], "").len(), 1);
    let refused = [noted("find", What::Refused)];
    assert_eq!(base().judge(&refused, 0, &[], ""), ["find refused it"]);
    assert_eq!(Case { may_refuse: true, ..base() }.judge(&refused, 0, &[], ""), [""; 0]);
    let misfits = [Noted { misfits: words("find has no b"), ..noted("find", What::Refused) }];
    assert_eq!(Case { may_refuse: true, ..base() }.judge(&misfits, 0, &[], "").len(), 1);
    let written = [noted("find", What::Written)];
    assert_eq!(base().judge(&written, 0, &[], "").len(), 1);
    let proposed = [noted("find", What::Proposed), noted("find", What::Proposed)];
    let case = Case { max_proposals: Some(1), ..base() };
    assert_eq!(case.judge(&proposed, 1, &[], "").len(), 1);
}
