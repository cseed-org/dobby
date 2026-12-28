//! What every implementation of a port must do. Run each check on the fake and on the real client
//! in front of a mock server, so the fake cannot drift from the truth. The client's own tests add
//! what only HTTP can show: timeouts, 429, 303, broken JSON and expired tokens.

use dobby_app::connectors::actions;
use dobby_core::{
    ErrorKind, Sensitive,
    ids::{ChannelId, MessageId, UserId},
    output::Message,
    ports::{
        Connectors, Dashboard, Discord, MeetingNotes, Model, Transcriber,
        connectors::{ConnectionStatus, ConnectorCall, Service},
        dashboard::{
            Approved, BotStatus, Certainty, Check, DesignStage, DesignType, EventChange,
            EventQuery, EventTime, Field, Filing, Invitee, MeetingChange, MeetingResult, Moment,
            NewDesign, NewMeeting, NewMeetingNote, NewPurchase, NoteAnswer, NoteEnd, NoteItem,
            NoteItemKind, NoteKind, NoteState, NoteStatus, ProjectChange, PurchaseStatus,
            PurchaseType, Reader, Receipt, Recording, Ref, Told, Urgency,
        },
        discord::{ChannelPlace, Destination, MessageRange, MessageRef, PostedMessage, ThreadInfo},
        meeting_notes::NotesProgress,
        model::{ModelMessage, ModelRequest, OutputFormat, ToolDefinition},
    },
    redaction::RedactedText,
};
use jiff::{Timestamp, civil};
use serde_json::{Value, json};

/// `closed` is someone who does not accept DMs, `stranger` someone outside the server.
pub async fn discord(port: &dyn Discord, channel: ChannelId, closed: UserId, stranger: UserId) {
    let to = Destination::Channel(channel);
    let first = port.send(to, &Message::new("one")).await.unwrap();
    assert_eq!(first.channel, channel);
    port.edit(first, &Message::new("two")).await.unwrap();
    assert_eq!(port.message(first).await.unwrap().unwrap().content.expose(), "two");
    let long = Message::new("word ".repeat(1000));
    assert_eq!(port.edit(first, &long).await.unwrap_err().kind(), ErrorKind::InvalidInput);
    let last = port.send(to, &long).await.unwrap();

    let texts = |messages: Vec<PostedMessage>| -> Vec<_> {
        messages.into_iter().map(|message| message.content.into_exposed()).collect()
    };
    let after = texts(port.messages(channel, MessageRange::After(first.message)).await.unwrap());
    assert_eq!(after.len(), 3, "a long message is sent whole, as several");
    assert_eq!(after.concat().matches("word").count(), 1000);
    let before = texts(port.messages(channel, MessageRange::Before(last.message)).await.unwrap());
    assert_eq!((before.len(), before[0].as_str()), (3, "two"));
    assert_eq!(texts(port.messages(channel, MessageRange::Latest).await.unwrap()).len(), 4);
    let gone = MessageRef { message: MessageId::new(1), ..first };
    assert_eq!(port.message(gone).await.unwrap(), None);

    let refused = port.send(Destination::Person(closed), &Message::new("hi")).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Unreachable);
    assert_eq!(port.member(stranger).await.unwrap(), None);
    let place = [ChannelPlace { id: channel, parent: None }];
    assert!(port.visible_channels(stranger, &place).await.unwrap().is_empty());
    assert!(port.visible_channels(closed, &[]).await.unwrap().is_empty());
    assert!(!port.seen_only_by(ChannelId::new(1), &[].into()).await.unwrap(), "no such channel");
    assert!(!port.roles_can_read(ChannelId::new(1), &[].into()).await.unwrap(), "no such channel");
    assert!(!port.roles_can_read(channel, &[].into()).await.unwrap(), "no role");

    assert!(port.can_write(channel).await.unwrap(), "it just did");
    assert!(!port.can_write(ChannelId::new(1)).await.unwrap(), "no such channel");

    let thread = port.create_thread(channel, "Synthetic thread").await.unwrap();
    assert_ne!(thread, channel);
    port.send(Destination::Channel(thread), &Message::new("hi")).await.unwrap();
    let place = ChannelPlace { id: thread, parent: Some(channel) };
    let known = [ThreadInfo { place, is_dobbys: true }];
    let latest = port.messages(thread, MessageRange::Latest).await.unwrap();
    assert!(latest.iter().all(|message| message.in_dobbys_thread) && latest.len() == 1);
    assert_eq!(port.threads(channel, Timestamp::MAX).await.unwrap(), known, "it is open");
    assert_eq!(port.threads(thread, Timestamp::UNIX_EPOCH).await.unwrap(), []);
    port.archive_thread(thread).await.unwrap();
    assert_eq!(port.threads(channel, Timestamp::UNIX_EPOCH).await.unwrap(), known);

    let question = port.send(to, &Message::new("a question")).await.unwrap();
    let on_it = port.thread_on(question, "Dobby and Sam").await.unwrap();
    assert_eq!(port.thread_on(question, "Dobby and Sam").await.unwrap(), on_it, "only one");
    assert_eq!(on_it.get(), question.message.get());
    port.send(Destination::Channel(on_it), &Message::new("an answer")).await.unwrap();
    assert!(port.thread_on(gone, "Dobby and Sam").await.is_err());
}

/// The model first answers "pong", then calls the tool `lookup`, then stops at its limit, and then is
/// down.
pub async fn model(port: &dyn Model) {
    let request = ModelRequest {
        messages: vec![ModelMessage::User(RedactedText::fixed("ping"))],
        output: OutputFormat::Text,
        max_tokens: 16,
    };
    let reply = port.complete(&request).await.unwrap();
    assert_eq!((reply.text.as_str(), reply.cut_off), ("pong", false));
    assert!(port.ready().is_ok() && !port.is_waking());
    let parameters = json!({
        "type": "object",
        "properties": {"id": {"type": "integer"}},
        "required": ["id"],
        "additionalProperties": false,
    });
    let tool = ToolDefinition { name: "lookup", description: "Looks up", parameters };
    let with_tools = ModelRequest { output: OutputFormat::Tools(vec![tool]), ..request.clone() };
    let reply = port.complete(&with_tools).await.unwrap();
    assert_eq!(reply.tool_calls.len(), 1);
    assert_eq!(reply.tool_calls[0].name, "lookup");
    assert!(serde_json::from_str::<Value>(reply.tool_calls[0].arguments.as_str()).is_ok());
    assert!(port.complete(&request).await.unwrap().cut_off);
    assert_eq!(port.complete(&request).await.unwrap_err().kind(), ErrorKind::Unavailable);
}

/// Notion is connected, LinkedIn's sign-in expired and Luma is not connected. The first call works.
/// The answer to the second, which changes something, gets lost.
pub async fn connectors(port: &dyn Connectors) {
    assert_eq!(port.status(Service::Notion).await.unwrap(), ConnectionStatus::Connected);
    assert_eq!(port.status(Service::Luma).await.unwrap(), ConnectionStatus::NotConnected);
    assert_eq!(port.status(Service::LinkedIn).await.unwrap(), ConnectionStatus::Expired);
    let call =
        |service, action| ConnectorCall { service, action, arguments: json!({"query": "picnic"}) };
    assert!(port.call(&call(Service::Notion, actions::notion::SEARCH)).await.is_ok());
    let lost = port.call(&call(Service::Notion, actions::notion::CREATE_PAGE)).await.unwrap_err();
    assert!(!lost.kind().had_no_effect(), "it may have happened");
    for (service, action) in [
        (Service::Luma, actions::luma::EVENTS),
        (Service::Luma, actions::luma::INVITE),
        (Service::LinkedIn, actions::linkedin::POST),
    ] {
        let refused = port.call(&call(service, action)).await.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::NotConfigured, "{action}");
    }
    // Neither an unknown action nor one of another service.
    for action in ["NOTION_DELETE_BLOCK", actions::linkedin::POST] {
        let refused = port.call(&call(Service::Notion, action)).await.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::NotFound, "{action}");
    }
}

/// What is on the dashboard before [`dashboard`] begins, by its ID there. The officer has no requests.
pub struct OnDashboard {
    pub officer: UserId,
    /// The officer's, in lower case.
    pub email: String,
    /// Has no account.
    pub stranger: UserId,
    /// With a lead, a team and a place, on 8 January 2027 at 18:00 for the club. That is the 9th in UTC.
    /// Nothing is from 12 to 20 January.
    pub event: String,
    pub event_without_lead: String,
    /// The only one.
    pub project: String,
    pub team: String,
}

pub async fn dashboard(port: &dyn Dashboard, there: &OnDashboard) {
    let OnDashboard {
        officer,
        email,
        stranger,
        event: id,
        event_without_lead,
        project: project_id,
        ..
    } = there;
    let (officer, stranger) = (*officer, *stranger);
    let reader = Reader::Officer(officer);
    let by = |key| Approved::new(officer, key);
    let status = BotStatus {
        version: "1.0.0".into(),
        started_at: "2026-12-26T12:00:00Z".parse().unwrap(),
        practice_mode: None,
        checks: vec![Check { name: "discord", ok: true }, Check { name: "model", ok: false }],
    };
    assert!(port.is_set_up());
    assert!(matches!(port.tell(&status).await.unwrap(), Told::Heard(_)));
    let start = port.changes(None).await.unwrap();
    assert!(start.reset && start.items.is_empty());
    assert!(!port.changes(Some(&start.cursor)).await.unwrap().reset);
    let officers = port.officers().await.unwrap();
    assert!(officers.iter().any(|known| known.discord_id == Some(officer) && known.active));
    let asked = ["nobody@example.org", email, &email.to_uppercase()].map(Sensitive::from);
    assert_eq!(port.are_active_officers(officer, &asked).await.unwrap(), [false, true, true]);

    let event = port.event(reader, id).await.unwrap().unwrap();
    assert_eq!(port.event(Reader::Dobby, id).await.unwrap().unwrap(), event);
    assert_eq!(port.event(reader, "no-such-event").await.unwrap(), None);
    let all = EventQuery { when: EventTime::All, ..EventQuery::default() };
    assert!(port.events(reader, &all).await.unwrap().contains(&event));
    let other = EventQuery { search: Some("no such name".into()), ..all.clone() };
    assert_eq!(port.events(reader, &other).await.unwrap(), []);
    for (day, is_there) in [(8, true), (9, false)] {
        let day = Some(civil::date(2027, 1, day));
        let query = EventQuery { from: day, to: day, ..all.clone() };
        for reader in [reader, Reader::Dobby] {
            let found = port.events(reader, &query).await.unwrap();
            assert_eq!(found.contains(&event), is_there, "days are the club's: {day:?}");
        }
    }

    let change = EventChange {
        name: Some("Synthetic picnic".into()),
        location: Field::Clear,
        capacity: Field::To(40),
        ..EventChange::default()
    };
    let seen = &event.updated_at;
    let changed = port.change_event(by("contract-01"), id, seen, &change).await.unwrap();
    assert_eq!(changed.name.expose(), "Synthetic picnic");
    assert_eq!((changed.location.clone(), changed.capacity), (None, Some(40)));
    let again = port.change_event(by("contract-01"), id, seen, &change).await.unwrap();
    assert_eq!(again, changed, "a repeated key changes nothing");
    let overtaken = port.change_event(by("contract-02"), id, seen, &change).await.unwrap_err();
    assert_eq!(overtaken.kind(), ErrorKind::Conflict, "it is no longer as it was seen");
    let other = EventChange { name: Some("Other".into()), ..EventChange::default() };
    let reused = port.change_event(by("contract-01"), id, &changed.updated_at, &other).await;
    assert_eq!(reused.unwrap_err().kind(), ErrorKind::Conflict, "a key is for one change");

    let reused = port.change_event(by("contract-01"), id, &changed.updated_at, &change).await;
    assert_eq!(reused.unwrap_err().kind(), ErrorKind::Conflict, "what was seen belongs to it");
    let (day, seen) = (Field::To(civil::date(2027, 1, 9)), &changed.updated_at);
    let both = EventChange { tentative_from: day, tentative_to: day, ..EventChange::default() };
    for (key, wrong) in [("contract-05", EventChange::default()), ("contract-06", both)] {
        let refused = port.change_event(by(key), id, seen, &wrong).await.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::InvalidInput);
    }
    let unled = port.event(reader, event_without_lead).await.unwrap().unwrap().updated_at;
    let refused = port
        .change_event(by("contract-07"), event_without_lead, &unled, &change)
        .await
        .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::InvalidInput, "it needs a lead first");

    let project = port.projects(reader).await.unwrap().remove(0);
    let change = ProjectChange { stage: Some("Shipped".into()), ..ProjectChange::default() };
    let changed = port
        .change_project(by("contract-03"), project_id, &project.updated_at, &change)
        .await
        .unwrap();
    assert_eq!(changed.stage, "Shipped");

    meetings(port, there).await;
    requests(port, there).await;

    let refusals = [
        port.event(Reader::Officer(stranger), id).await.unwrap_err(),
        port.purchases(stranger).await.unwrap_err(),
        port.are_active_officers(stranger, &asked).await.unwrap_err(),
        port.submit_purchase(Approved::new(stranger, "contract-04"), "x").await.unwrap_err(),
    ];
    for refused in refusals {
        assert_eq!(refused.kind(), ErrorKind::NotAllowed);
    }
}

/// The guests of a meeting that exists, and where an officer's own invitations go. `there` as for
/// [`dashboard`]; the officer is in its team.
pub async fn guests(port: &dyn Dashboard, there: &OnDashboard) {
    let (officer, team) = (there.officer, there.team.clone());
    let by = |key| Approved::new(officer, key);
    let officers = port.officers().await.unwrap();
    let person = officers.iter().find(|known| known.discord_id == Some(officer)).unwrap();
    let person = person.id.clone();
    let at = |time: &str| Some(Moment::At(time.parse().unwrap()));
    let new = NewMeeting {
        calendar_key: "internal".into(),
        title: "Synthetic planning".into(),
        description: None,
        location: None,
        starts_at: at("2027-01-13T02:00:00Z"),
        ends_at: at("2027-01-13T03:00:00Z"),
        tentative_from: None,
        tentative_to: None,
        invitees: vec![Invitee::Subteam(team.clone())],
        send_invites: false,
    };
    let ids = |all: &[Ref]| all.iter().map(|one| one.id.clone()).collect::<Vec<_>>();
    let meeting = port.create_meeting(by("contract-60"), &new).await.unwrap();
    let guests = meeting.guests.unwrap();
    assert_eq!(ids(&guests.teams), std::slice::from_ref(&team));
    assert!(guests.officers.is_empty() && !guests.everyone && guests.emails == 0);

    let change = MeetingChange {
        add_invitees: vec![Invitee::User(person.clone())],
        remove_invitees: vec![Invitee::Subteam(team.clone())],
        send_invites: Some(false),
        ..MeetingChange::default()
    };
    let (id, seen) = (&meeting.id, &meeting.updated_at);
    let changed = port.change_meeting(by("contract-61"), id, seen, &change).await.unwrap();
    let guests = changed.guests.clone().unwrap();
    assert_eq!(ids(&guests.officers), std::slice::from_ref(&person));
    assert!(guests.teams.is_empty());
    assert_eq!(port.change_meeting(by("contract-61"), id, seen, &change).await.unwrap(), changed);

    let (add, remove) = (&change.add_invitees, &change.remove_invitees);
    let unknown = vec![Invitee::User("nobody".into())];
    let wrong = [
        ("contract-62", vec![], remove.clone(), "only someone invited by name can be taken off"),
        ("contract-63", add.clone(), add.clone(), "nobody is added and taken off at once"),
        ("contract-64", unknown, vec![], "only an officer or a team can be added"),
    ];
    for (key, add_invitees, remove_invitees, why) in wrong {
        let change = MeetingChange { add_invitees, remove_invitees, ..change.clone() };
        let refused = port.change_meeting(by(key), id, &changed.updated_at, &change).await;
        assert_eq!(refused.unwrap_err().kind(), ErrorKind::InvalidInput, "{why}");
    }

    calendar_email(port, there).await;
}

async fn calendar_email(port: &dyn Dashboard, there: &OnDashboard) {
    let (officer, stranger) = (there.officer, there.stranger);
    let by = |key| Approved::new(officer, key);
    let account = Sensitive::from(there.email.as_str());
    let before = port.calendar_email(officer).await.unwrap();
    assert_eq!(before.account_email.as_ref(), Some(&account));
    assert_eq!((&before.calendar_email, &before.effective_email), (&None, &before.account_email));

    let other = Sensitive::from(" Calendar@Example.org ");
    for _ in 0..2 {
        let now = port.set_calendar_email(by("contract-70"), Some(&other)).await.unwrap();
        assert_eq!(now.account_email.as_ref(), Some(&account));
        assert_eq!(now.calendar_email, Some("calendar@example.org".into()));
        assert_eq!(now.effective_email, now.calendar_email);
        assert_eq!(port.calendar_email(officer).await.unwrap(), now);
    }
    let wrong = port.set_calendar_email(by("contract-71"), Some(&"nowhere".into())).await;
    assert_eq!(wrong.unwrap_err().kind(), ErrorKind::InvalidInput);
    assert_eq!(port.set_calendar_email(by("contract-72"), None).await.unwrap(), before);

    let refused = port.calendar_email(stranger).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::NotAllowed);
    let by = Approved::new(stranger, "contract-73");
    let refused = port.set_calendar_email(by, Some(&other)).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::NotAllowed);
}

/// Meeting notes, which the simulated dashboard doesn't have yet. `there` as for [`dashboard`].
pub async fn meeting_notes(port: &dyn Dashboard, there: &OnDashboard) {
    let officer = there.officer;
    let by = |key| Filing::new(officer, key);
    let now = |answer: NoteAnswer| match answer {
        NoteAnswer::Now(note) => *note,
        NoteAnswer::Over(end) => panic!("it ended: {end:?}"),
    };
    let new = NewMeetingNote {
        title: "Synthetic weekly".into(),
        starts_at: "2026-12-26T19:00:00Z".parse().unwrap(),
        ends_at: None,
        recording: Recording::Processing,
        restricted: false,
        attendee_ids: vec!["no-such-officer".into()],
        event_id: Some("no-such-event".into()),
    };
    let made = now(port.new_meeting_note(by("contract-n1"), &new).await.unwrap());
    assert_eq!((made.status, made.recording), (NoteStatus::Draft, Some(Recording::Processing)));
    let draft = made.draft.clone().unwrap();
    assert_eq!(draft.kind, NoteKind::Discord);
    assert!(draft.event.is_none() && draft.attendees.is_empty(), "what is unknown is left out");
    let again = now(port.new_meeting_note(by("contract-n1"), &new).await.unwrap());
    assert_eq!(again, made, "a repeated key makes no second one");
    let other = NewMeetingNote { restricted: true, ..new.clone() };
    let reused = port.new_meeting_note(by("contract-n1"), &other).await.unwrap_err();
    assert_eq!(reused.kind(), ErrorKind::Conflict);
    let backwards =
        NewMeetingNote { ends_at: Some("2026-12-26T18:00:00Z".parse().unwrap()), ..new.clone() };
    let refused = port.new_meeting_note(by("contract-n9"), &backwards).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::InvalidInput);

    let id = &*made.id;
    assert_eq!(now(port.meeting_note(officer, id).await.unwrap()), made);
    assert!(port.meeting_note(there.stranger, id).await.is_err());
    let gone = port.meeting_note(officer, "no-such-meeting").await.unwrap();
    assert_eq!(gone, NoteAnswer::Over(NoteEnd::Gone));

    let failed = NoteState { recording: Recording::Failed, reason: Some("Synthetic") };
    let state = now(port.set_note_state(by("contract-n2"), id, &failed).await.unwrap());
    assert_eq!(state.recording, Some(Recording::Failed));
    let unexplained = NoteState { reason: None, ..failed };
    let refused = port.set_note_state(by("contract-n3"), id, &unexplained).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::InvalidInput);

    let item = NoteItem {
        kind: NoteItemKind::Decision,
        certainty: Certainty::Decided,
        text: "The mixer moves to Friday.".into(),
        owner: None,
        due: None,
        event_ids: vec![there.event.clone(), "deleted".into()],
        project_ids: vec![there.project.clone()],
    };
    let result = MeetingResult {
        starts_at: None,
        ends_at: None,
        attendee_ids: vec![],
        summary: String::new(),
        gaps: vec![],
        items: vec![item.clone()],
    };
    let filed = now(port.file_meeting_result(by("contract-n4"), id, &result).await.unwrap());
    assert_eq!(filed.recording, Some(Recording::Done));
    let late = port.set_note_state(by("contract-n5"), id, &failed).await.unwrap();
    assert_eq!(late, NoteAnswer::Over(NoteEnd::Done));
    let linked = NoteItem { text: "See https://example.org".into(), ..item.clone() };
    // The dashboard takes the address out by itself.
    let linked = MeetingResult { items: vec![linked], ..result.clone() };
    now(port.file_meeting_result(by("contract-n6"), id, &linked).await.unwrap());
    let endless = NoteItem { text: "a".repeat(NoteItem::MAX_TEXT + 1), ..item };
    let wrong = MeetingResult { items: vec![endless], ..result.clone() };
    let refused = port.file_meeting_result(by("contract-n8"), id, &wrong).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::InvalidInput);
    let newer = MeetingResult { summary: "Synthetic".into(), ..result };
    let reused = port.file_meeting_result(by("contract-n4"), id, &newer).await.unwrap_err();
    assert_eq!(reused.kind(), ErrorKind::Conflict);
    now(port.file_meeting_result(by("contract-n7"), id, &newer).await.unwrap());
}

async fn meetings(port: &dyn Dashboard, there: &OnDashboard) {
    let officer = there.officer;
    let by = |key| Approved::new(officer, key);
    let reader = Reader::Officer(officer);
    let at = |text: &str| Some(Moment::parse(text).unwrap());
    let new = NewMeeting {
        calendar_key: "internal".into(),
        title: "Synthetic planning".into(),
        description: None,
        location: Some("Room 1".into()),
        // 18:00 on the 12th for the club.
        starts_at: at("2027-01-13T02:00:00Z"),
        ends_at: at("2027-01-13T03:00:00Z"),
        tentative_from: None,
        tentative_to: None,
        invitees: vec![Invitee::Subteam(there.team.clone())],
        send_invites: true,
    };
    let meeting = port.create_meeting(by("contract-10"), &new).await.unwrap();
    assert_eq!(port.create_meeting(by("contract-10"), &new).await.unwrap(), meeting);
    let (from, to) = (civil::date(2027, 1, 12), civil::date(2027, 1, 13));
    assert_eq!(port.calendar(reader, from, to).await.unwrap(), std::slice::from_ref(&meeting));
    assert_eq!(port.calendar(reader, to, civil::date(2027, 1, 20)).await.unwrap(), []);

    let seen = &meeting.updated_at;
    let silent = MeetingChange { title: Some("Moved".into()), ..MeetingChange::default() };
    let refused = port.change_meeting(by("contract-11"), &meeting.id, seen, &silent).await;
    assert_eq!(refused.unwrap_err().kind(), ErrorKind::InvalidInput, "say whether to email guests");
    let change = MeetingChange { send_invites: Some(true), ..silent };
    let changed = port.change_meeting(by("contract-12"), &meeting.id, seen, &change).await.unwrap();
    assert_eq!(changed.title.expose(), "Moved");
    let stale = port.delete_meeting(by("contract-13"), &meeting.id, seen).await.unwrap_err();
    assert_eq!(stale.kind(), ErrorKind::Conflict);
    for _ in 0..2 {
        let seen = &changed.updated_at;
        port.delete_meeting(by("contract-14"), &meeting.id, seen).await.unwrap();
    }
    assert_eq!(port.calendar(reader, from, to).await.unwrap(), []);
}

async fn requests(port: &dyn Dashboard, there: &OnDashboard) {
    let officer = there.officer;
    let by = |key| Approved::new(officer, key);
    let options = port.request_options(officer).await.unwrap();
    let new = NewPurchase {
        kind: PurchaseType::Reimbursement,
        title: "Synthetic snacks".into(),
        vendor: "Shop".into(),
        item_url: None,
        quantity: 2,
        unit_cost_cents: 1250,
        tax_ship_cents: 100,
        expense_account_id: options.expense_accounts[0].id.clone(),
        fund_id: options.funds[0].id.clone(),
        event_id: Some(there.event.clone()),
        justification: "For the mixer".into(),
        needed_by: Some(civil::date(2027, 1, 12)),
        submit: false,
    };
    let draft = port.create_purchase(by("contract-20"), &new).await.unwrap();
    assert_eq!((draft.status, draft.total_cents), (PurchaseStatus::Draft, 2600));
    assert_eq!(port.create_purchase(by("contract-20"), &new).await.unwrap(), draft);
    let receipt = Receipt {
        name: "receipt.pdf".into(),
        content_type: "application/pdf",
        bytes: b"%PDF-1.4 synthetic".to_vec(),
    };
    for _ in 0..2 {
        port.attach_receipt(by("contract-21"), &draft.id, &receipt).await.unwrap();
    }
    for _ in 0..2 {
        let sent = port.submit_purchase(by("contract-22"), &draft.id).await.unwrap();
        assert_eq!((sent.status, sent.attachments), (PurchaseStatus::Submitted, 1));
    }
    let twice = port.submit_purchase(by("contract-23"), &draft.id).await.unwrap_err();
    assert_eq!(twice.kind(), ErrorKind::Conflict);
    assert_eq!(port.purchases(officer).await.unwrap().len(), 1);
    assert!(port.purchase(officer, &draft.id).await.unwrap().is_some());
    assert_eq!(port.purchase(officer, "someone-elses").await.unwrap(), None);

    let new = NewDesign {
        title: "Synthetic poster".into(),
        kind: DesignType::Poster,
        brief: "A poster".into(),
        formats: None,
        due_date: None,
        urgency: Urgency::Normal,
        event_id: None,
    };
    let design = port.create_design(by("contract-24"), &new).await.unwrap();
    assert_eq!(design.stage, DesignStage::New);
    assert_eq!(port.create_design(by("contract-24"), &new).await.unwrap(), design);
    assert_eq!(port.designs(officer).await.unwrap(), std::slice::from_ref(&design));
    assert_eq!(port.design(officer, &design.id).await.unwrap(), Some(design));
    assert_eq!(port.design(officer, "someone-elses").await.unwrap(), None);
}

/// Silence is accepted and makes no text.
pub async fn transcriber(port: &dyn Transcriber) {
    let mut session = port.start().await.unwrap();
    session.push(&[0; 16_000]).await.unwrap();
    session.push(&[0; 16_000]).await.unwrap();
    let news = session.heard().await.unwrap();
    assert_eq!(news.heard_ms, 2000);
    assert!(news.passages.is_empty() && news.done_ms <= news.heard_ms && !news.is_behind());
    assert_eq!(session.finish().await.unwrap(), []);
}

/// `meeting` waits to be recorded by `officer`, and `done` has its notes. `other` is an active officer who
/// started neither, and `left` isn't an officer any more.
pub async fn recorder_notes(
    port: &dyn MeetingNotes,
    (officer, other, left): (UserId, UserId, UserId),
    meeting: &str,
    done: &str,
) {
    let noted = port.meeting(officer, meeting).await.unwrap().unwrap();
    assert!(noted.to_record().is_some() && noted.url.starts_with("https://"), "{noted:?}");
    assert!(port.meeting(officer, done).await.unwrap().unwrap().to_record().is_none());
    assert_eq!(port.meeting(officer, "unknown").await.unwrap(), None);
    assert_eq!(port.meeting(other, meeting).await.unwrap(), None, "someone else's");
    let refused = port.meeting(left, meeting).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::NotAllowed);

    let failed = NotesProgress::Failed("Dobby could not turn the sound into text.");
    let steps = [
        ("contract-1", NotesProgress::Recording),
        ("contract-1", NotesProgress::Recording),
        ("contract-2", failed),
        ("contract-3", NotesProgress::Processing),
    ];
    for (key, progress) in steps {
        port.set_progress(officer, meeting, progress, key).await.unwrap();
    }
    for (who, meeting, kind) in [
        (officer, done, ErrorKind::Conflict),
        (officer, "unknown", ErrorKind::NotFound),
        (other, meeting, ErrorKind::NotFound),
        (left, meeting, ErrorKind::NotAllowed),
    ] {
        let refused = port.set_progress(who, meeting, NotesProgress::Recording, "contract-4").await;
        assert_eq!(refused.unwrap_err().kind(), kind);
    }
}
