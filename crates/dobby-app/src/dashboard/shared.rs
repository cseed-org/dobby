//! Stands in front of the client and answers from a short cache. An answer goes only to someone the
//! dashboard accepted just before.

use async_trait::async_trait;
use dobby_core::{
    ErrorKind, Result, Sensitive,
    clock::Clock,
    ids::UserId,
    ports::dashboard::{
        Approved, BotStatus, CalendarEmail, Changes, Dashboard, Design, Event, EventChange,
        EventQuery, Filing, Meeting, MeetingChange, MeetingResult, NewDesign, NewMeeting,
        NewMeetingNote, NewPurchase, NoteAnswer, NoteState, Officer, Program, Project,
        ProjectChange, Purchase, Reader, Receipt, RequestOptions, Revision, Told,
    },
};
use jiff::{SignedDuration, Timestamp, civil::Date};
use std::{
    collections::HashMap,
    hash::Hash,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

/// How long an answer is used again.
const FRESH: SignedDuration = SignedDuration::from_secs(30);

pub struct Shared {
    inner: Arc<dyn Dashboard>,
    clock: Arc<dyn Clock>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Grows with each write: what was read before it is not kept.
    writes: u64,
    /// When the dashboard last accepted this officer. It checks them only when it is asked.
    accepted: HashMap<UserId, Timestamp>,
    officers: Kept<(), Vec<Officer>>,
    events: Kept<(Option<Reader>, EventQuery), Vec<Event>>,
    event: Kept<String, Option<Event>>,
    programs: Kept<(), Vec<Program>>,
    projects: Kept<(), Vec<Project>>,
    calendar: Kept<(Date, Date), Vec<Meeting>>,
    options: Kept<UserId, RequestOptions>,
}

type Kept<K, V> = HashMap<K, (Timestamp, V)>;
/// Picks one of the caches.
type Cache<K, V> = fn(&mut State) -> &mut Kept<K, V>;

fn is_fresh(then: Timestamp, now: Timestamp) -> bool {
    // A clock that was set back must not keep something for longer.
    then <= now && now.duration_since(then) < FRESH
}

impl State {
    fn forget(&mut self) {
        *self = Self { writes: self.writes + 1, ..Self::default() };
    }
}

impl Shared {
    pub fn new(inner: Arc<dyn Dashboard>, clock: Arc<dyn Clock>) -> Self {
        Self { inner, clock, state: Mutex::default() }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn cached<K: Eq + Hash, V: Clone>(
        &self,
        cache: Cache<K, V>,
        key: K,
        reader: Reader,
        read: impl Future<Output = Result<V>>,
    ) -> Result<V> {
        let now = self.clock.now();
        let writes = {
            let mut state = self.state();
            let may_see = match reader {
                Reader::Dobby => true,
                Reader::Officer(officer) => {
                    state.accepted.get(&officer).is_some_and(|then| is_fresh(*then, now))
                }
            };
            let known = cache(&mut state).get(&key).filter(|(then, _)| is_fresh(*then, now));
            if let (true, Some((_, value))) = (may_see, known) {
                return Ok(value.clone());
            }
            state.writes
        };
        let value = self.heard(reader, read.await)?;
        let mut state = self.state();
        if state.writes == writes {
            if let Reader::Officer(officer) = reader {
                state.accepted.retain(|_, then| is_fresh(*then, now));
                state.accepted.insert(officer, now);
            }
            let cache = cache(&mut state);
            cache.retain(|_, (then, _)| is_fresh(*then, now));
            cache.insert(key, (now, value.clone()));
        }
        Ok(value)
    }

    /// Someone the dashboard refused gets nothing from the cache any more.
    fn heard<T>(&self, reader: Reader, result: Result<T>) -> Result<T> {
        if let (Reader::Officer(officer), Err(error)) = (reader, &result)
            && error.kind() == ErrorKind::NotAllowed
        {
            self.state().accepted.remove(&officer);
        }
        result
    }

    /// For what belongs to one officer. It is read each time.
    async fn own<T>(&self, officer: UserId, read: impl Future<Output = Result<T>>) -> Result<T> {
        self.heard(Reader::Officer(officer), read.await)
    }

    async fn written<T>(&self, write: impl Future<Output = Result<T>>) -> Result<T> {
        let result = write.await;
        // Also after a failure: it may have happened, or the record was out of date.
        self.state().forget();
        result
    }
}

#[async_trait]
impl Dashboard for Shared {
    fn is_set_up(&self) -> bool {
        self.inner.is_set_up()
    }

    async fn tell(&self, status: &BotStatus) -> Result<Told> {
        self.inner.tell(status).await
    }

    async fn changes(&self, cursor: Option<&str>) -> Result<Changes> {
        self.inner.changes(cursor).await
    }

    async fn officers(&self) -> Result<Vec<Officer>> {
        self.cached(|state| &mut state.officers, (), Reader::Dobby, self.inner.officers()).await
    }

    /// Asked each time: it decides who has to approve.
    async fn are_active_officers(
        &self,
        officer: UserId,
        addresses: &[Sensitive],
    ) -> Result<Vec<bool>> {
        self.inner.are_active_officers(officer, addresses).await
    }

    async fn events(&self, reader: Reader, query: &EventQuery) -> Result<Vec<Event>> {
        let read = self.inner.events(reader, query);
        // The dashboard reads days in the time zone of the officer who asks.
        let zone_of = (query.from.is_some() || query.to.is_some()).then_some(reader);
        self.cached(|state| &mut state.events, (zone_of, query.clone()), reader, read).await
    }

    async fn event(&self, reader: Reader, id: &str) -> Result<Option<Event>> {
        let read = self.inner.event(reader, id);
        self.cached(|state| &mut state.event, id.to_owned(), reader, read).await
    }

    async fn programs(&self, reader: Reader) -> Result<Vec<Program>> {
        let read = self.inner.programs(reader);
        self.cached(|state| &mut state.programs, (), reader, read).await
    }

    async fn projects(&self, reader: Reader) -> Result<Vec<Project>> {
        let read = self.inner.projects(reader);
        self.cached(|state| &mut state.projects, (), reader, read).await
    }

    async fn calendar(&self, reader: Reader, from: Date, to: Date) -> Result<Vec<Meeting>> {
        let read = self.inner.calendar(reader, from, to);
        self.cached(|state| &mut state.calendar, (from, to), reader, read).await
    }

    async fn change_event(
        &self,
        by: Approved<'_>,
        id: &str,
        seen: &Revision,
        change: &EventChange,
    ) -> Result<Event> {
        self.written(self.inner.change_event(by, id, seen, change)).await
    }

    async fn change_project(
        &self,
        by: Approved<'_>,
        id: &str,
        seen: &Revision,
        change: &ProjectChange,
    ) -> Result<Project> {
        self.written(self.inner.change_project(by, id, seen, change)).await
    }

    async fn meeting_note(&self, officer: UserId, id: &str) -> Result<NoteAnswer> {
        self.inner.meeting_note(officer, id).await
    }

    // Drafts change nothing that is kept here.
    async fn new_meeting_note(&self, by: Filing<'_>, new: &NewMeetingNote) -> Result<NoteAnswer> {
        self.inner.new_meeting_note(by, new).await
    }

    async fn set_note_state(
        &self,
        by: Filing<'_>,
        id: &str,
        state: &NoteState,
    ) -> Result<NoteAnswer> {
        self.inner.set_note_state(by, id, state).await
    }

    async fn file_meeting_result(
        &self,
        by: Filing<'_>,
        id: &str,
        result: &MeetingResult,
    ) -> Result<NoteAnswer> {
        self.inner.file_meeting_result(by, id, result).await
    }

    async fn create_meeting(&self, by: Approved<'_>, meeting: &NewMeeting) -> Result<Meeting> {
        self.written(self.inner.create_meeting(by, meeting)).await
    }

    async fn change_meeting(
        &self,
        by: Approved<'_>,
        id: &str,
        seen: &Revision,
        change: &MeetingChange,
    ) -> Result<Meeting> {
        self.written(self.inner.change_meeting(by, id, seen, change)).await
    }

    async fn delete_meeting(&self, by: Approved<'_>, id: &str, seen: &Revision) -> Result<()> {
        self.written(self.inner.delete_meeting(by, id, seen)).await
    }

    async fn calendar_email(&self, officer: UserId) -> Result<CalendarEmail> {
        self.own(officer, self.inner.calendar_email(officer)).await
    }

    async fn set_calendar_email(
        &self,
        by: Approved<'_>,
        address: Option<&Sensitive>,
    ) -> Result<CalendarEmail> {
        self.written(self.inner.set_calendar_email(by, address)).await
    }

    async fn request_options(&self, officer: UserId) -> Result<RequestOptions> {
        let (reader, read) = (Reader::Officer(officer), self.inner.request_options(officer));
        self.cached(|state| &mut state.options, officer, reader, read).await
    }

    async fn purchases(&self, officer: UserId) -> Result<Vec<Purchase>> {
        self.own(officer, self.inner.purchases(officer)).await
    }

    async fn purchase(&self, officer: UserId, id: &str) -> Result<Option<Purchase>> {
        self.own(officer, self.inner.purchase(officer, id)).await
    }

    async fn create_purchase(&self, by: Approved<'_>, request: &NewPurchase) -> Result<Purchase> {
        self.written(self.inner.create_purchase(by, request)).await
    }

    async fn submit_purchase(&self, by: Approved<'_>, id: &str) -> Result<Purchase> {
        self.written(self.inner.submit_purchase(by, id)).await
    }

    async fn attach_receipt(&self, by: Approved<'_>, id: &str, receipt: &Receipt) -> Result<()> {
        self.written(self.inner.attach_receipt(by, id, receipt)).await
    }

    async fn designs(&self, officer: UserId) -> Result<Vec<Design>> {
        self.own(officer, self.inner.designs(officer)).await
    }

    async fn design(&self, officer: UserId, id: &str) -> Result<Option<Design>> {
        self.own(officer, self.inner.design(officer, id)).await
    }

    async fn create_design(&self, by: Approved<'_>, request: &NewDesign) -> Result<Design> {
        self.written(self.inner.create_design(by, request)).await
    }
}

#[cfg(test)]
mod tests;
