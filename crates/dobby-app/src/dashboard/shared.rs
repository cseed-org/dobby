//! All officers share the 120 reads a minute of Dobby's token. This stands in front of the client:
//! it answers from a short cache, and stops one person before they use up everyone's share.
//!
//! Writes need no limit here. Each is confirmed by a person, and the dashboard allows an officer at
//! most half of the token's 20 a minute.

use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    clock::Clock,
    ids::UserId,
    ports::dashboard::{
        Approved, Changes, Dashboard, Design, Event, EventChange, EventQuery, Meeting,
        MeetingChange, NewDesign, NewMeeting, NewNote, NewPurchase, Officer, Program, Project,
        ProjectChange, Purchase, Reader, Receipt, RequestOptions, Revision,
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
const MINUTE: SignedDuration = SignedDuration::from_mins(1);
/// Reads a minute for one person, and for all people together. The rest is for Dobby's own jobs.
const PER_PERSON: usize = 20;
const PER_EVERYONE: usize = 90;

pub struct Shared {
    inner: Arc<dyn Dashboard>,
    clock: Arc<dyn Clock>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Grows with each write: what was read before it is not kept.
    writes: u64,
    /// When each read that a person caused was sent, over the last minute.
    reads: Vec<(Timestamp, UserId)>,
    /// When the dashboard last accepted this officer. It checks them only when it is asked.
    accepted: HashMap<UserId, Timestamp>,
    officers: Kept<(), Vec<Officer>>,
    events: Kept<EventQuery, Vec<Event>>,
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
        let (writes, reads) = (self.writes + 1, std::mem::take(&mut self.reads));
        *self = Self { writes, reads, ..Self::default() };
    }

    fn spend(&mut self, person: UserId, now: Timestamp) -> Result<()> {
        self.reads.retain(|(then, _)| *then <= now && now.duration_since(*then) < MINUTE);
        let own = self.reads.iter().filter(|(_, who)| *who == person).count();
        if own >= PER_PERSON {
            let error = Error::new(ErrorKind::RateLimited, "asking the dashboard: one person");
            return Err(error.told("That was a lot at once. Try again in a minute."));
        }
        if self.reads.len() >= PER_EVERYONE {
            return Err(Error::new(ErrorKind::RateLimited, "asking the dashboard: everyone"));
        }
        self.reads.push((now, person));
        Ok(())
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
            if let Reader::Officer(officer) = reader {
                state.spend(officer, now)?;
            }
            state.writes
        };
        let value = read.await?;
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

    /// For what belongs to one officer. It is read each time.
    fn own(&self, officer: UserId) -> Result<()> {
        self.state().spend(officer, self.clock.now())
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
    async fn changes(&self, cursor: Option<&str>) -> Result<Changes> {
        self.inner.changes(cursor).await
    }

    async fn officers(&self) -> Result<Vec<Officer>> {
        self.cached(|state| &mut state.officers, (), Reader::Dobby, self.inner.officers()).await
    }

    async fn events(&self, reader: Reader, query: &EventQuery) -> Result<Vec<Event>> {
        let read = self.inner.events(reader, query);
        self.cached(|state| &mut state.events, query.clone(), reader, read).await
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

    async fn add_note(&self, by: Approved<'_>, note: &NewNote) -> Result<()> {
        self.written(self.inner.add_note(by, note)).await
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

    async fn request_options(&self, officer: UserId) -> Result<RequestOptions> {
        let (reader, read) = (Reader::Officer(officer), self.inner.request_options(officer));
        self.cached(|state| &mut state.options, officer, reader, read).await
    }

    async fn purchases(&self, officer: UserId) -> Result<Vec<Purchase>> {
        self.own(officer)?;
        self.inner.purchases(officer).await
    }

    async fn purchase(&self, officer: UserId, id: &str) -> Result<Option<Purchase>> {
        self.own(officer)?;
        self.inner.purchase(officer, id).await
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
        self.own(officer)?;
        self.inner.designs(officer).await
    }

    async fn design(&self, officer: UserId, id: &str) -> Result<Option<Design>> {
        self.own(officer)?;
        self.inner.design(officer, id).await
    }

    async fn create_design(&self, by: Approved<'_>, request: &NewDesign) -> Result<Design> {
        self.written(self.inner.create_design(by, request)).await
    }
}

#[cfg(test)]
mod tests;
