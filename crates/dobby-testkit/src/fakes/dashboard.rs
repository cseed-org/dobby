use super::{Shared, fake};
use crate::dashboard::club_zone;
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result, Sensitive,
    ids::UserId,
    ports::dashboard::{
        Approved, BotAnswer, BotStatus, Changes, Dashboard, Design, DesignNeeds, DesignStage,
        DesignState, Event, EventChange, EventQuery, EventStatus, EventTime, Field, Filing,
        Meeting, MeetingChange, MeetingKind, MeetingNote, MeetingResult, Moment, NewDesign,
        NewMeeting, NewMeetingNote, NewPurchase, NoteAnswer, NoteDraft, NoteEnd, NoteItem,
        NoteKind, NoteState, NoteStatus, Officer, Program, Project, ProjectChange, Purchase,
        PurchaseNeeds, PurchaseStatus, Reader, Receipt, Recording, Ref, RequestOptions, Revision,
        Rsvps, Told,
    },
};
use jiff::{SignedDuration, civil::Date};
use serde::Serialize;
use std::collections::BTreeMap;

const LONGEST_MEETING: SignedDuration = SignedDuration::from_hours(24);

/// Refuses anyone who is not one of its active officers, as the real one does.
#[derive(Default)]
pub struct FakeDashboard(Shared<DashboardState>);
fake!(FakeDashboard, DashboardState);

#[derive(Default)]
pub struct DashboardState {
    pub officers: Vec<Officer>,
    /// What Dobby told about itself.
    pub statuses: Vec<BotStatus>,
    /// What it hears then. Without this, an answer that says nothing.
    pub told: Option<Told>,
    /// Email addresses, in lower case, and the ID of the officer whose each is.
    pub addresses: BTreeMap<String, String>,
    /// In the order `events` gives them.
    pub events: Vec<Event>,
    pub programs: Vec<Program>,
    pub projects: Vec<Project>,
    pub meetings: Vec<Meeting>,
    pub options: Option<RequestOptions>,
    /// Under Meeting Notes. A test changes them as officers do there, and takes one out to delete it.
    pub meeting_notes: Vec<NoteHere>,
    /// Makes every call for them fail: `NotBuilt` for a dashboard from before them.
    pub meeting_notes_fail: Option<ErrorKind>,
    /// Takes the next result, but its answer gets lost.
    pub lose_next_answer: bool,
    /// What Dobby said of how far it is, each time.
    pub note_states: Vec<Recording>,
    /// Whose it is, and the request.
    pub purchases: Vec<(UserId, Purchase)>,
    pub designs: Vec<(UserId, Design)>,
    /// The purchase request's ID, and the receipt.
    pub receipts: Vec<(String, Receipt)>,
    /// Makes the next receipt fail, however many other calls come first.
    pub fail_next_receipt: Option<ErrorKind>,
    /// Receipts never get an answer: Dobby stops while it sends one.
    pub receipts_hang: bool,
    /// What the next call to `changes` with a cursor gives.
    pub changes: Vec<dobby_core::ports::dashboard::Changed>,
    /// As for a club without a dashboard. Only `is_set_up` shows it.
    pub is_missing: bool,
    /// While this is set, `changes` can't be read.
    pub fail_changes: bool,
    /// Each read, for tests of what is asked for.
    pub reads: Vec<(&'static str, Reader)>,
    /// Each write's officer and key, what it was, and the ID of its result.
    pub keys: BTreeMap<(UserId, String), (String, String)>,
    revisions: u32,
}

#[derive(Clone, Debug)]
pub struct NoteHere {
    pub officer: UserId,
    pub note: MeetingNote,
    /// What Dobby filed last.
    pub result: Option<MeetingResult>,
    /// What Dobby last said of how far it is, if it failed.
    pub reason: Option<&'static str>,
}

fn refuse(kind: ErrorKind) -> Error {
    Error::new(kind, "asking the fake dashboard")
}

impl DashboardState {
    fn check(&self, officer: UserId) -> Result<()> {
        if self.officers.iter().any(|known| known.active && known.discord_id == Some(officer)) {
            Ok(())
        } else {
            Err(refuse(ErrorKind::NotAllowed))
        }
    }

    fn read(&mut self, what: &'static str, reader: Reader) -> Result<()> {
        self.reads.push((what, reader));
        match reader {
            Reader::Officer(officer) => self.check(officer),
            Reader::Dobby => Ok(()),
        }
    }

    /// The ID that this write made before, if it is a repeat.
    fn repeated(&self, by: &Approved<'_>, what: &str) -> Result<Option<String>> {
        self.check(by.officer())?;
        let is_allowed = |c: char| c.is_ascii_alphanumeric() || "._:-".contains(c);
        if !(8..=128).contains(&by.key().len()) || !by.key().chars().all(is_allowed) {
            return Err(refuse(ErrorKind::InvalidInput));
        }
        match self.keys.get(&(by.officer(), by.key().to_owned())) {
            Some((known, id)) if known == what => Ok(Some(id.clone())),
            Some(_) => Err(refuse(ErrorKind::Conflict)),
            None => Ok(None),
        }
    }

    fn save(&mut self, by: &Approved<'_>, what: String, id: &str) {
        self.keys.insert((by.officer(), by.key().to_owned()), (what, id.to_owned()));
    }

    fn check_notes(&self, officer: UserId) -> Result<()> {
        self.meeting_notes_fail.map_or_else(|| self.check(officer), |kind| Err(refuse(kind)))
    }

    fn own_note(&mut self, officer: UserId, id: &str) -> Option<&mut NoteHere> {
        self.meeting_notes.iter_mut().find(|it| it.officer == officer && it.note.id == id)
    }

    fn note(&mut self, officer: UserId, id: &str) -> NoteAnswer {
        match self.own_note(officer, id) {
            Some(here) => NoteAnswer::Now(Box::new(here.note.clone())),
            None => NoteAnswer::Over(NoteEnd::Gone),
        }
    }

    /// Unknown and inactive officers are left out.
    fn active(&self, ids: &[String]) -> Vec<Ref> {
        let officers = self.officers.iter().filter(|officer| officer.active);
        let wanted = officers.filter(|officer| ids.contains(&officer.id));
        wanted.map(|it| Ref { id: it.id.clone(), name: it.name.clone() }).collect()
    }

    fn next(&mut self) -> Revision {
        self.revisions += 1;
        let minute = self.revisions;
        Revision::new(format!("2026-12-26T{:02}:{:02}:00.000Z", minute / 60, minute % 60))
    }

    fn next_id(&self, kind: &str) -> String {
        format!("{kind}-{}", self.keys.len() + 1)
    }
}

/// What tells one write from another.
fn what(name: &str, id: &str, body: &impl Serialize) -> String {
    format!("{name} {id} {}", serde_json::to_string(body).unwrap())
}

fn apply<T: Clone>(field: &Field<T>, to: &mut Option<T>) {
    match field {
        Field::Keep => {}
        Field::Clear => *to = None,
        Field::To(value) => *to = Some(value.clone()),
    }
}

fn found<'a, T>(
    list: &'a mut [T],
    is_it: impl Fn(&T) -> bool,
    seen: &Revision,
    revision: impl Fn(&T) -> &Revision,
) -> Result<&'a mut T> {
    let item = list.iter_mut().find(|item| is_it(item)).ok_or(refuse(ErrorKind::NotFound))?;
    if revision(item) == seen { Ok(item) } else { Err(refuse(ErrorKind::Conflict)) }
}

/// As the dashboard checks it.
fn is_right(result: &MeetingResult) -> bool {
    let fits = |text: &str, most: usize| (1..=most).contains(&text.chars().count());
    let item = |item: &NoteItem| {
        fits(&item.text, NoteItem::MAX_TEXT)
            && [&item.owner, &item.due]
                .into_iter()
                .flatten()
                .all(|it| fits(it, NoteItem::MAX_DETAIL))
            && item.event_ids.len() <= NoteItem::MAX_LINKS
            && item.project_ids.len() <= NoteItem::MAX_LINKS
    };
    result.summary.chars().count() <= 4000
        && result.attendee_ids.len() <= MeetingResult::MAX_ATTENDEES
        && result.gaps.len() <= MeetingResult::MAX_GAPS
        && result.gaps.iter().all(|gap| fits(gap, MeetingResult::MAX_GAP))
        && result.items.len() <= MeetingResult::MAX_ITEMS
        && result.items.iter().all(item)
}

impl FakeDashboard {
    /// An active officer without teams.
    pub fn officer(id: &str, discord: UserId) -> Officer {
        Officer {
            id: id.into(),
            discord_id: Some(discord),
            name: "Sam".into(),
            teams: vec![],
            active: true,
        }
    }

    /// A published event with a date, a lead and a team, as the dashboard wants before anyone changes
    /// it. It needs nothing.
    pub fn event(id: &str, name: &str) -> Event {
        Event {
            id: id.into(),
            name: name.into(),
            status: EventStatus::Published,
            starts_at: Some("2027-01-09T02:00:00Z".parse().unwrap()),
            ends_at: None,
            tentative_from: None,
            tentative_to: None,
            location: None,
            capacity: None,
            luma_url: None,
            lead: Some(Ref { id: "u1".into(), name: "Sam".into() }),
            hosts: vec![],
            host_teams: vec![Ref { id: "t1".into(), name: "Events".into() }],
            design: DesignNeeds { indicator: DesignState::NotNeeded, open: 0, due_date: None },
            purchases: PurchaseNeeds { waiting: 0, approved: 0, done: 0, needed_by: None },
            rsvps: Rsvps { registered: 0, checked_in: 0 },
            updated_at: Revision::new("2026-12-01T00:00:00.000Z"),
        }
    }

    pub fn project(id: &str, name: &str) -> Project {
        Project {
            id: id.into(),
            name: name.into(),
            description: "".into(),
            track: "Software".into(),
            stage: "Building".into(),
            cohort: "Winter 2027".into(),
            updated_at: Revision::new("2026-12-01T00:00:00.000Z"),
        }
    }
}

#[async_trait]
impl Dashboard for FakeDashboard {
    fn is_set_up(&self) -> bool {
        !self.edit(|state| state.is_missing)
    }

    async fn tell(&self, status: &BotStatus) -> Result<Told> {
        self.0.call(|state| {
            state.statuses.push(status.clone());
            Ok(state.told.clone().unwrap_or_else(|| Told::Heard(BotAnswer::default())))
        })
    }

    async fn changes(&self, cursor: Option<&str>) -> Result<Changes> {
        self.0.call(|state| {
            if state.fail_changes {
                return Err(refuse(ErrorKind::Unavailable));
            }
            let reset = cursor.is_none();
            let items = if reset { vec![] } else { std::mem::take(&mut state.changes) };
            Ok(Changes { items, cursor: "cursor-1".into(), more: false, reset })
        })
    }

    async fn officers(&self) -> Result<Vec<Officer>> {
        self.0.call(|state| {
            state.read("officers", Reader::Dobby)?;
            Ok(state.officers.clone())
        })
    }

    async fn are_active_officers(
        &self,
        officer: UserId,
        addresses: &[Sensitive],
    ) -> Result<Vec<bool>> {
        self.0.call(|state| {
            state.read("whose addresses", Reader::Officer(officer))?;
            let is_active = |address: &Sensitive| {
                let id = state.addresses.get(&address.expose().to_ascii_lowercase());
                id.is_some_and(|id| state.officers.iter().any(|it| it.active && it.id == *id))
            };
            Ok(addresses.iter().map(is_active).collect())
        })
    }

    async fn events(&self, reader: Reader, query: &EventQuery) -> Result<Vec<Event>> {
        self.0.call(|state| {
            state.read("events", reader)?;
            let day = |event: &Event| {
                let start = event.starts_at.map(|at| at.to_zoned_datetime(club_zone()).date());
                start.or(event.tentative_from)
            };
            let search = query.search.as_ref().map(|text| text.expose().to_lowercase());
            let fits = |event: &&Event| {
                let has_ended = event.status == EventStatus::Completed;
                let name = event.name.expose().to_lowercase();
                (match query.when {
                    EventTime::Upcoming => !has_ended,
                    EventTime::Past => has_ended,
                    EventTime::All => true,
                }) && search.as_ref().is_none_or(|search| name.contains(search))
                    && query.from.is_none_or(|from| day(event).is_some_and(|day| day >= from))
                    && query.to.is_none_or(|to| day(event).is_some_and(|day| day <= to))
            };
            Ok(state.events.iter().filter(fits).cloned().collect())
        })
    }

    async fn event(&self, reader: Reader, id: &str) -> Result<Option<Event>> {
        self.0.call(|state| {
            state.read("event", reader)?;
            Ok(state.events.iter().find(|event| event.id == id).cloned())
        })
    }

    async fn programs(&self, reader: Reader) -> Result<Vec<Program>> {
        self.0.call(|state| {
            state.read("programs", reader)?;
            Ok(state.programs.clone())
        })
    }

    async fn projects(&self, reader: Reader) -> Result<Vec<Project>> {
        self.0.call(|state| {
            state.read("projects", reader)?;
            Ok(state.projects.clone())
        })
    }

    async fn calendar(&self, reader: Reader, from: Date, to: Date) -> Result<Vec<Meeting>> {
        self.0.call(|state| {
            state.read("calendar", reader)?;
            let is_in = |meeting: &&Meeting| {
                let start = meeting.starts_at.map(|at| at.date(&club_zone()));
                start.or(meeting.tentative_from).is_some_and(|day| day >= from && day < to)
            };
            Ok(state.meetings.iter().filter(is_in).cloned().collect())
        })
    }

    async fn change_event(
        &self,
        by: Approved<'_>,
        id: &str,
        seen: &Revision,
        change: &EventChange,
    ) -> Result<Event> {
        self.0.call(|state| {
            let what = what("event", id, &(seen, change));
            if state.repeated(&by, &what)?.is_none() {
                let next = state.next();
                let is_it = |event: &Event| event.id == id;
                if *change == EventChange::default() {
                    return Err(refuse(ErrorKind::InvalidInput));
                }
                let saved = found(&mut state.events, is_it, seen, |event| &event.updated_at)?;
                let mut event = saved.clone();
                if let Some(name) = &change.name {
                    event.name = name.as_str().into();
                }
                apply(&change.starts_at, &mut event.starts_at);
                apply(&change.ends_at, &mut event.ends_at);
                apply(&change.tentative_from, &mut event.tentative_from);
                apply(&change.tentative_to, &mut event.tentative_to);
                apply(&change.capacity, &mut event.capacity);
                match &change.location {
                    Field::Keep => {}
                    Field::Clear => event.location = None,
                    Field::To(place) => event.location = Some(place.as_str().into()),
                }
                let person = |id: &String| Ref { id: id.clone(), name: id.as_str().into() };
                if let Some(lead) = &change.host_user_id {
                    event.lead = Some(person(lead));
                }
                if let Some(teams) = &change.host_team_ids {
                    event.host_teams = teams.iter().map(person).collect();
                }
                if let Some(hosts) = &change.host_officer_ids {
                    event.hosts = hosts.iter().map(person).collect();
                }
                let is_tentative = event.tentative_from.is_some() && event.tentative_to.is_some();
                let has_days = event.tentative_from.is_some() || event.tentative_to.is_some();
                let has_date = if event.starts_at.is_some() { !has_days } else { is_tentative };
                if event.lead.is_none() || event.host_teams.is_empty() || !has_date {
                    return Err(refuse(ErrorKind::InvalidInput));
                }
                event.updated_at = next;
                *saved = event;
                state.save(&by, what, id);
            }
            let event = state.events.iter().find(|event| event.id == id).cloned();
            event.ok_or(refuse(ErrorKind::NotFound))
        })
    }

    async fn change_project(
        &self,
        by: Approved<'_>,
        id: &str,
        seen: &Revision,
        change: &ProjectChange,
    ) -> Result<Project> {
        self.0.call(|state| {
            let what = what("project", id, &(seen, change));
            if state.repeated(&by, &what)?.is_none() {
                let next = state.next();
                let is_it = |project: &Project| project.id == id;
                if *change == ProjectChange::default() {
                    return Err(refuse(ErrorKind::InvalidInput));
                }
                let project =
                    found(&mut state.projects, is_it, seen, |project| &project.updated_at)?;
                if let Some(name) = &change.name {
                    project.name = name.as_str().into();
                }
                if let Some(description) = &change.description {
                    project.description = description.as_str().into();
                }
                if let Some(track) = &change.track {
                    project.track.clone_from(track);
                }
                if let Some(stage) = &change.stage {
                    project.stage.clone_from(stage);
                }
                project.updated_at = next;
                state.save(&by, what, id);
            }
            let project = state.projects.iter().find(|project| project.id == id).cloned();
            project.ok_or(refuse(ErrorKind::NotFound))
        })
    }

    async fn meeting_note(&self, officer: UserId, id: &str) -> Result<NoteAnswer> {
        self.0.call(|state| {
            state.check_notes(officer)?;
            Ok(state.note(officer, id))
        })
    }

    async fn new_meeting_note(&self, by: Filing<'_>, new: &NewMeetingNote) -> Result<NoteAnswer> {
        self.0.call(|state| {
            state.check_notes(by.officer())?;
            let ids = &new.attendee_ids;
            let is_right = (1..=200).contains(&new.title.chars().count())
                && new.ends_at.is_none_or(|end| {
                    end >= new.starts_at && end.duration_since(new.starts_at) <= LONGEST_MEETING
                })
                && ids.len() <= MeetingResult::MAX_ATTENDEES
                && matches!(new.recording, Recording::Recording | Recording::Processing);
            if !is_right {
                return Err(refuse(ErrorKind::InvalidInput));
            }
            let (key, what) = (Approved::new(by.officer(), by.key()), what("new notes", "", new));
            if let Some(id) = state.repeated(&key, &what)? {
                return Ok(state.note(by.officer(), &id));
            }
            let id = state.next_id("notes");
            let event = state.events.iter().find(|event| Some(&event.id) == new.event_id.as_ref());
            let draft = NoteDraft {
                title: new.title.as_str().into(),
                kind: NoteKind::Discord,
                starts_at: Some(new.starts_at),
                ends_at: new.ends_at,
                event: event.map(|event| Ref { id: event.id.clone(), name: event.name.clone() }),
                attendees: state.active(ids),
                restricted: new.restricted,
                text_edited: false,
            };
            let note = MeetingNote {
                id: id.clone(),
                status: NoteStatus::Draft,
                recording: Some(new.recording),
                url: format!("https://dashboard.example.org/meeting-notes?id={id}"),
                draft: Some(draft),
            };
            let (officer, result, reason) = (by.officer(), None, None);
            state.meeting_notes.push(NoteHere { officer, note, result, reason });
            state.save(&key, what, &id);
            Ok(state.note(officer, &id))
        })
    }

    async fn set_note_state(
        &self,
        by: Filing<'_>,
        id: &str,
        new: &NoteState,
    ) -> Result<NoteAnswer> {
        self.0.call(|state| {
            state.check_notes(by.officer())?;
            let fits = (new.recording == Recording::Failed) == new.reason.is_some();
            if !fits || new.recording == Recording::Done {
                return Err(refuse(ErrorKind::InvalidInput));
            }
            let (key, what) = (Approved::new(by.officer(), by.key()), what("notes state", id, new));
            if state.repeated(&key, &what)?.is_none()
                && let Some(here) = state.own_note(by.officer(), id)
            {
                if here.note.draft.is_none() {
                    return Ok(NoteAnswer::Over(NoteEnd::NotDraft));
                }
                if here.note.recording == Some(Recording::Done) {
                    return Ok(NoteAnswer::Over(NoteEnd::Done));
                }
                here.note.recording = Some(new.recording);
                here.reason = new.reason;
                state.note_states.push(new.recording);
                state.save(&key, what, id);
            }
            Ok(state.note(by.officer(), id))
        })
    }

    async fn file_meeting_result(
        &self,
        by: Filing<'_>,
        id: &str,
        result: &MeetingResult,
    ) -> Result<NoteAnswer> {
        self.0.call(|state| {
            state.check_notes(by.officer())?;
            if !is_right(result) {
                return Err(refuse(ErrorKind::InvalidInput));
            }
            let (key, what) = (Approved::new(by.officer(), by.key()), what("notes", id, result));
            if state.repeated(&key, &what)?.is_none() {
                let added = state.active(&result.attendee_ids);
                let Some(here) = state.own_note(by.officer(), id) else {
                    return Ok(NoteAnswer::Over(NoteEnd::Gone));
                };
                let Some(draft) = &mut here.note.draft else {
                    return Ok(NoteAnswer::Over(NoteEnd::NotDraft));
                };
                // The first one is taken whatever the officer wrote.
                if draft.text_edited && here.result.is_some() {
                    return Ok(NoteAnswer::Over(NoteEnd::Edited));
                }
                draft.starts_at = result.starts_at.or(draft.starts_at);
                draft.ends_at = result.ends_at.or(draft.ends_at);
                let is_new = |one: &Ref| draft.attendees.iter().all(|known| known.id != one.id);
                let added: Vec<_> = added.into_iter().filter(is_new).collect();
                draft.attendees.extend(added);
                here.note.recording = Some(Recording::Done);
                here.result = Some(result.clone());
                state.save(&key, what, id);
            }
            if std::mem::take(&mut state.lose_next_answer) {
                return Err(refuse(ErrorKind::Timeout));
            }
            Ok(state.note(by.officer(), id))
        })
    }

    async fn create_meeting(&self, by: Approved<'_>, new: &NewMeeting) -> Result<Meeting> {
        self.0.call(|state| {
            let what = what("new meeting", "", new);
            let id = if let Some(id) = state.repeated(&by, &what)? {
                id
            } else {
                let id = state.next_id("meeting");
                let meeting = Meeting {
                    id: id.clone(),
                    calendar_key: new.calendar_key.clone(),
                    title: new.title.as_str().into(),
                    starts_at: new.starts_at,
                    ends_at: new.ends_at,
                    all_day: matches!(new.starts_at, Some(Moment::On(_))),
                    tentative_from: new.tentative_from,
                    tentative_to: new.tentative_to,
                    location: new.location.clone().unwrap_or_default().into(),
                    kind: MeetingKind::Meeting,
                    done: false,
                    source_kind: "manual".into(),
                    source_id: None,
                    send_invites: new.send_invites,
                    editable: true,
                    updated_at: state.next(),
                };
                state.meetings.push(meeting);
                state.save(&by, what, &id);
                id
            };
            let meeting = state.meetings.iter().find(|meeting| meeting.id == id).cloned();
            meeting.ok_or(refuse(ErrorKind::NotFound))
        })
    }

    async fn change_meeting(
        &self,
        by: Approved<'_>,
        id: &str,
        seen: &Revision,
        change: &MeetingChange,
    ) -> Result<Meeting> {
        self.0.call(|state| {
            let what = what("meeting", id, &(seen, change));
            if state.repeated(&by, &what)?.is_none() {
                let next = state.next();
                let is_it = |meeting: &Meeting| meeting.id == id;
                let meeting =
                    found(&mut state.meetings, is_it, seen, |meeting| &meeting.updated_at)?;
                if !meeting.editable {
                    return Err(refuse(ErrorKind::NotAllowed));
                }
                if meeting.send_invites && change.send_invites.is_none() {
                    return Err(refuse(ErrorKind::InvalidInput));
                }
                if let Some(title) = &change.title {
                    meeting.title = title.as_str().into();
                }
                if let Some(location) = &change.location {
                    meeting.location = location.as_str().into();
                }
                apply(&change.starts_at, &mut meeting.starts_at);
                apply(&change.ends_at, &mut meeting.ends_at);
                apply(&change.tentative_from, &mut meeting.tentative_from);
                apply(&change.tentative_to, &mut meeting.tentative_to);
                meeting.send_invites = change.send_invites.unwrap_or(false);
                meeting.updated_at = next;
                state.save(&by, what, id);
            }
            let meeting = state.meetings.iter().find(|meeting| meeting.id == id).cloned();
            meeting.ok_or(refuse(ErrorKind::NotFound))
        })
    }

    async fn delete_meeting(&self, by: Approved<'_>, id: &str, seen: &Revision) -> Result<()> {
        self.0.call(|state| {
            let what = what("delete meeting", id, seen);
            if state.repeated(&by, &what)?.is_none() {
                let is_it = |meeting: &Meeting| meeting.id == id;
                let meeting =
                    found(&mut state.meetings, is_it, seen, |meeting| &meeting.updated_at)?;
                if !meeting.editable {
                    return Err(refuse(ErrorKind::NotAllowed));
                }
                state.meetings.retain(|meeting| meeting.id != id);
                state.save(&by, what, id);
            }
            Ok(())
        })
    }

    async fn request_options(&self, officer: UserId) -> Result<RequestOptions> {
        self.0.call(|state| {
            state.read("options", Reader::Officer(officer))?;
            let none = RequestOptions { expense_accounts: vec![], funds: vec![] };
            Ok(state.options.clone().unwrap_or(none))
        })
    }

    async fn purchases(&self, officer: UserId) -> Result<Vec<Purchase>> {
        self.0.call(|state| {
            state.read("purchases", Reader::Officer(officer))?;
            let own = state.purchases.iter().rev().filter(|(who, _)| *who == officer);
            Ok(own.map(|(_, purchase)| purchase.clone()).collect())
        })
    }

    async fn purchase(&self, officer: UserId, id: &str) -> Result<Option<Purchase>> {
        self.0.call(|state| {
            state.read("purchase", Reader::Officer(officer))?;
            let is_it =
                |(who, purchase): &&(UserId, Purchase)| *who == officer && purchase.id == id;
            Ok(state.purchases.iter().find(is_it).map(|(_, purchase)| purchase.clone()))
        })
    }

    async fn create_purchase(&self, by: Approved<'_>, new: &NewPurchase) -> Result<Purchase> {
        self.0.call(|state| {
            let what = what("new purchase", "", new);
            let id = if let Some(id) = state.repeated(&by, &what)? {
                id
            } else {
                let id = state.next_id("purchase");
                let status =
                    if new.submit { PurchaseStatus::Submitted } else { PurchaseStatus::Draft };
                let purchase = Purchase {
                    id: id.clone(),
                    number: format!("PR-2027-{:03}", state.purchases.len() + 1),
                    title: new.title.as_str().into(),
                    vendor: new.vendor.as_str().into(),
                    status,
                    total_cents: i64::from(new.quantity) * new.unit_cost_cents + new.tax_ship_cents,
                    event_id: new.event_id.clone(),
                    needed_by: new.needed_by,
                    comment: None,
                    attachments: 0,
                    updated_at: state.next(),
                };
                state.purchases.push((by.officer(), purchase));
                state.save(&by, what, &id);
                id
            };
            let found = state.purchases.iter().find(|(_, purchase)| purchase.id == id);
            found.map(|(_, purchase)| purchase.clone()).ok_or(refuse(ErrorKind::NotFound))
        })
    }

    async fn submit_purchase(&self, by: Approved<'_>, id: &str) -> Result<Purchase> {
        self.0.call(|state| {
            let what = what("submit", id, &());
            let is_new = state.repeated(&by, &what)?.is_none();
            let next = state.next();
            let mut own = state.purchases.iter_mut();
            let purchase = own.find(|(who, known)| *who == by.officer() && known.id == id);
            let (_, purchase) = purchase.ok_or(refuse(ErrorKind::NotFound))?;
            if is_new {
                if purchase.status != PurchaseStatus::Draft {
                    return Err(refuse(ErrorKind::Conflict));
                }
                purchase.status = PurchaseStatus::Submitted;
                purchase.updated_at = next;
            }
            let purchase = purchase.clone();
            if is_new {
                state.save(&by, what, id);
            }
            Ok(purchase)
        })
    }

    async fn attach_receipt(&self, by: Approved<'_>, id: &str, receipt: &Receipt) -> Result<()> {
        if self.edit(|state| state.receipts_hang) {
            std::future::pending::<()>().await;
        }
        self.0.call(|state| {
            if let Some(kind) = state.fail_next_receipt.take() {
                return Err(refuse(kind));
            }
            let file = (receipt.name.expose(), receipt.content_type, &receipt.bytes);
            let what = what("receipt", id, &file);
            if state.repeated(&by, &what)?.is_none() {
                let mut own = state.purchases.iter_mut();
                let purchase = own.find(|(who, known)| *who == by.officer() && known.id == id);
                purchase.ok_or(refuse(ErrorKind::NotFound))?.1.attachments += 1;
                state.receipts.push((id.into(), receipt.clone()));
                state.save(&by, what, id);
            }
            Ok(())
        })
    }

    async fn designs(&self, officer: UserId) -> Result<Vec<Design>> {
        self.0.call(|state| {
            state.read("designs", Reader::Officer(officer))?;
            let own = state.designs.iter().rev().filter(|(who, _)| *who == officer);
            Ok(own.map(|(_, design)| design.clone()).collect())
        })
    }

    async fn design(&self, officer: UserId, id: &str) -> Result<Option<Design>> {
        self.0.call(|state| {
            state.read("design", Reader::Officer(officer))?;
            let is_it = |(who, design): &&(UserId, Design)| *who == officer && design.id == id;
            Ok(state.designs.iter().find(is_it).map(|(_, design)| design.clone()))
        })
    }

    async fn create_design(&self, by: Approved<'_>, new: &NewDesign) -> Result<Design> {
        self.0.call(|state| {
            let what = what("new design", "", new);
            let id = if let Some(id) = state.repeated(&by, &what)? {
                id
            } else {
                let id = state.next_id("design");
                let design = Design {
                    id: id.clone(),
                    title: new.title.as_str().into(),
                    stage: DesignStage::New,
                    due_date: new.due_date,
                    event_id: new.event_id.clone(),
                    assignee: None,
                    updated_at: state.next(),
                };
                state.designs.push((by.officer(), design));
                state.save(&by, what, &id);
                id
            };
            let found = state.designs.iter().find(|(_, design)| design.id == id);
            found.map(|(_, design)| design.clone()).ok_or(refuse(ErrorKind::NotFound))
        })
    }
}
