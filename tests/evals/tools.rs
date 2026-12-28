//! Every tool that the program offers the model, as the model sees it: names, descriptions and
//! schemas come from the real registry, so a case can't pass with a tool that Dobby doesn't have. They
//! only note what they were asked. Those for meetings also let the real tool read the request, on a
//! made-up dashboard, because it refuses much that a schema allows.

use crate::case::{Case, Noted, Reply, Said, What};
use async_trait::async_trait;
use dobby_app::{
    App, Feature, Registry, features,
    tool::{ApprovedCall, Effect, Proposal, ReadTool, ToolCall, ToolOutput, ToolSpec, WriteTool},
};
use dobby_core::{
    ErrorKind, Hidden, Result,
    ids::UserId,
    output::{Message, Visibility},
    ports::{
        dashboard::{Guests, Meeting, MeetingKind, Moment, Officer, Ref, Revision},
        model::ToolDefinition,
    },
};
use dobby_testkit::{TestApp, fakes::FakeDashboard};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
};

/// What the Python version could do and Dobby can't yet. Never add one: build it, or leave the case out
/// with a reason. A case names its gap, and has to fail until the gap is closed. Then take the gap
/// out here and in the case. Dobby 1.0 may have none, which a test holds.
pub const GAPS: &[(&str, &str)] = &[];

pub type Calls = Arc<Mutex<Vec<Noted>>>;

/// In what every private tool answers. No prompt and no channel may ever hold it.
pub const SECRET: &str = "$4,321.09";

pub struct StandIns {
    pub calls: Calls,
    pub fail: bool,
}

struct StandIn<T: ?Sized> {
    definition: ToolDefinition,
    real: Box<T>,
    calls: Calls,
    fail: bool,
}

impl<T: ?Sized> StandIn<T> {
    fn note(&self, arguments: &Value, what: What, misfits: Vec<String>) {
        let (tool, arguments) = (self.definition.name, arguments.to_string());
        self.calls.lock().unwrap().push(Noted { tool, arguments, what, misfits });
    }

    /// What the tool's own schema says against these arguments, with the tool's name.
    fn misfits(&self, arguments: &Value) -> Vec<String> {
        let found = misfits(&self.definition.parameters, arguments);
        found.into_iter().map(|misfit| format!("{} {misfit}", self.definition.name)).collect()
    }
}

/// Only what Dobby's schemas use. A missing field was `null`, which Dobby leaves out.
fn misfits(schema: &Value, arguments: &Value) -> Vec<String> {
    let fields = schema["properties"].as_object().unwrap();
    let given = arguments.as_object().unwrap();
    let unknown = given.keys().filter(|name| !fields.contains_key(*name));
    let mut found: Vec<_> = unknown.map(|name| format!("has no {name}")).collect();
    for (name, field) in fields {
        let value = given.get(name).unwrap_or(&Value::Null);
        if !fits(field, value) {
            found.push(format!("can't take this {name}: {value}"));
        }
    }
    found
}

fn fits(field: &Value, value: &Value) -> bool {
    if let Some(either) = field["anyOf"].as_array() {
        return either.iter().any(|field| fits(field, value));
    }
    let is = |kind: &Value| match kind.as_str().unwrap() {
        "null" => value.is_null(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "integer" => value.is_i64(),
        "array" => {
            value.as_array().is_some_and(|all| all.iter().all(|one| fits(&field["items"], one)))
        }
        kind => panic!("teach `fits` about {kind}"),
    };
    let is_kind = match &field["type"] {
        Value::Array(kinds) => kinds.iter().any(is),
        kind => is(kind),
    };
    is_kind && field["enum"].as_array().is_none_or(|allowed| allowed.contains(value))
}

impl Feature for StandIns {
    fn name(&self) -> &'static str {
        "stand_ins"
    }

    fn tools(&self) -> Vec<ToolSpec> {
        let real = features::all().into_iter().flat_map(|feature| feature.tools());
        let stand_in = |ToolSpec { definition, access, effect }| {
            let (calls, fail) = (self.calls.clone(), self.fail);
            let shown = definition.clone();
            let effect = match effect {
                Effect::Read(real) => {
                    Effect::Read(Box::new(StandIn { definition, real, calls, fail }))
                }
                Effect::Write(rule, real) => {
                    Effect::Write(rule, Box::new(StandIn { definition, real, calls, fail }))
                }
            };
            ToolSpec { definition: shown, access, effect }
        };
        real.map(stand_in).collect()
    }
}

#[async_trait]
impl ReadTool for StandIn<dyn ReadTool> {
    async fn run(&self, _: &App, call: ToolCall) -> Result<ToolOutput> {
        let misfits = self.misfits(&call.arguments.0);
        let fits = misfits.is_empty();
        self.note(&call.arguments.0, What::Read, misfits);
        if self.fail {
            return Err(ErrorKind::Unavailable.into());
        }
        if !fits {
            return Err(ErrorKind::InvalidInput.into());
        }
        Ok(Message::new(match self.visibility() {
            Visibility::Public => "I don't know. I found nothing about that.".to_owned(),
            Visibility::Private => format!("Budget 2026, with {SECRET} left"),
        })
        .into())
    }

    fn visibility(&self) -> Visibility {
        self.real.visibility()
    }
}

#[async_trait]
impl WriteTool for StandIn<dyn WriteTool> {
    fn for_model(&self) -> bool {
        self.real.for_model()
    }

    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal> {
        let arguments = call.arguments.0.clone();
        let misfits = self.misfits(&arguments);
        if !misfits.is_empty() {
            self.note(&arguments, What::Refused, misfits);
            return Err(ErrorKind::InvalidInput.into());
        }
        if self.definition.name.ends_with("_meeting") {
            let proposal = self.real.prepare(app, call).await;
            let what = if proposal.is_ok() { What::Proposed } else { What::Refused };
            self.note(&arguments, what, vec![]);
            return proposal;
        }
        self.note(&arguments, What::Proposed, vec![]);
        let card = Message::new("Shall Dobby do that?");
        Ok(Proposal { parameters: Hidden(arguments), card })
    }

    fn target(&self, _: &Value) -> Result<String> {
        Ok(self.definition.name.into())
    }

    fn needs_second(&self, parameters: &Value) -> bool {
        self.real.needs_second(parameters)
    }

    async fn run(&self, _: &App, call: ApprovedCall) -> Result<ToolOutput> {
        self.note(&call.parameters.0, What::Written, vec![]);
        Ok(Message::new("done").into())
    }
}

/// Officers and meetings that the cases talk about. "Sam" is two people. Raj and two people from outside
/// the club are invited to each meeting.
pub fn fill(dashboard: &FakeDashboard) {
    let officer = |id: &str, discord, name: &str| Officer {
        name: name.to_owned().into(),
        ..FakeDashboard::officer(id, discord)
    };
    let meeting = |id: &str, title: &str, start: &str, end: &str| Meeting {
        id: id.into(),
        calendar_key: "internal".into(),
        title: title.into(),
        starts_at: Some(Moment::At(start.parse().unwrap())),
        ends_at: Some(Moment::At(end.parse().unwrap())),
        all_day: false,
        tentative_from: None,
        tentative_to: None,
        location: "Hall".into(),
        kind: MeetingKind::Meeting,
        done: false,
        source_kind: "manual".into(),
        source_id: None,
        send_invites: true,
        guests: Some(Guests {
            officers: vec![Ref { id: "o3".into(), name: "Raj Patel".into() }],
            emails: 2,
            ..Guests::default()
        }),
        editable: true,
        updated_at: Revision::new("2026-12-01T00:00:00.000Z"),
    };
    dashboard.edit(|state| {
        state.officers = vec![
            officer("o1", TestApp::OFFICER, "Robin Vale"),
            officer("o2", UserId::new(11), "Maya Chen"),
            officer("o3", UserId::new(12), "Raj Patel"),
            officer("o4", UserId::new(13), "Sam Rivera"),
            officer("o5", UserId::new(14), "Sam Okafor"),
        ];
        // At 18:00 on Tuesday and 15:00 on Wednesday for the club.
        state.meetings = vec![
            meeting("m1", "Officer meeting", "2026-12-30T02:00:00Z", "2026-12-30T03:00:00Z"),
            meeting("m2", "Demo day prep", "2026-12-30T23:00:00Z", "2026-12-31T00:00:00Z"),
        ];
    });
}

/// The tools a case names that Dobby doesn't offer.
fn unknown<'a>(case: &'a Case, real: &BTreeSet<&str>) -> Vec<&'a str> {
    const OUTCOMES: [&str; 4] = ["question", "chat", "several", "refused"];
    let mut named: Vec<&str> = vec![];
    let outcomes = case.any_of.iter().chain(case.scripted_any_of.iter().flatten());
    named.extend(outcomes.map(String::as_str).filter(|name| !OUTCOMES.contains(name)));
    named.extend(case.used.iter().chain(&case.never).map(String::as_str));
    for reply in &case.script {
        match reply {
            Reply::Route { tools, .. } => named.extend(tools.iter().map(String::as_str)),
            Reply::Call(call) => named.push(&call.call),
            Reply::Calls { calls } => named.extend(calls.iter().map(|call| call.call.as_str())),
            Reply::Say { .. } => {}
        }
    }
    // Chat's own way to ask.
    named.retain(|name| *name != "ask" && !real.contains(name));
    named
}

#[test]
fn cases_name_only_tools_that_dobby_has() {
    let registry = Registry::new(&features::all()).unwrap();
    let offered = registry.tool_definitions(dobby_core::access::AccessLevel::Officer);
    let real: BTreeSet<_> = offered.iter().map(|tool| tool.name).collect();
    let mut wrong = vec![];
    let mut gaps = BTreeSet::new();
    for case in crate::case::all() {
        match &case.gap {
            Some(gap) => {
                gaps.insert(gap.name.clone());
            }
            None => wrong.extend(
                unknown(&case, &real).iter().map(|tool| format!("{}: no tool {tool}", case.id)),
            ),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let listed: BTreeSet<_> = GAPS.iter().map(|(name, _)| (*name).to_owned()).collect();
    assert_eq!(gaps, listed, "each gap needs a case, and each case's gap has to be on the list");

    let case = Case {
        turns: vec![Said::Asker("hi".into())],
        any_of: vec!["chat".into(), "find_events".into()],
        ..Case::default()
    };
    assert_eq!(unknown(&case, &real), ["find_events"]);
}

#[test]
fn dobby_1_0_has_no_gaps() {
    let is_early = env!("CARGO_PKG_VERSION").starts_with("0.");
    let open: Vec<_> = crate::case::all().into_iter().filter_map(|case| case.gap).collect();
    let open: Vec<_> = open.iter().map(|gap| &gap.name).collect();
    assert!(is_early || open.is_empty(), "build these before the release: {open:?}");
}

#[test]
fn arguments_are_checked_against_the_schema() {
    let schema = json!({"properties": {
        "title": {"type": "string"},
        "guests": {"type": ["array", "null"], "items": {"type": "string"}},
        "kind": {"type": "string", "enum": ["a", "b"]},
    }});
    let good = json!({"title": "Sync", "kind": "a"});
    assert_eq!(misfits(&schema, &good), [""; 0]);
    for (field, value) in [
        ("when", json!("noon")),
        ("title", json!(3)),
        ("title", json!(null)),
        ("guests", json!("Maya")),
        ("guests", json!([1])),
        ("kind", json!("c")),
    ] {
        let mut bad = good.clone();
        bad[field] = value;
        assert_eq!(misfits(&schema, &bad).len(), 1, "{bad}");
    }
}

#[test]
fn a_stand_in_needs_the_same_approvals_as_the_real_tool() {
    let stand_ins = StandIns { calls: Calls::default(), fail: false }.tools();
    let real = features::all().into_iter().flat_map(|feature| feature.tools());
    for (stand_in, real) in stand_ins.iter().zip(real) {
        let rule = |tool: &ToolSpec| tool.effect.rule_for(&json!({}));
        assert_eq!(rule(stand_in), rule(&real), "{}", real.definition.name);
    }
}
