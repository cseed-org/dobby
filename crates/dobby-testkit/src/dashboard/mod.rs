//! A simulated officer dashboard: `/api/agent/dobby/*` as its `docs/integrations.md#dobby` and its
//! server describe it, for the real program and the real client.

mod records;
mod routes;

use crate::server::{Server, wait_for};
use axum::Router;
use dobby_core::ids::UserId;
use jiff::{SignedDuration, Timestamp};
use records::Record;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

/// What goes wrong with one request.
#[derive(Clone, Copy, Debug)]
pub enum Failure {
    /// The dashboard refuses with this status and code, and nothing changes.
    Refused(u16, &'static str),
    /// A 429 that names these seconds.
    RateLimited(u32),
    /// Cloudflare Access answers in the dashboard's place, with its login page.
    Access,
    /// The request takes effect, but its answer never arrives.
    Lost,
}

/// One request as it came in.
#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    /// After `/api/agent/dobby/`, with the query.
    pub path: String,
    /// The Discord ID it was made for.
    pub officer: Option<String>,
    pub key: Option<String>,
    /// `Null` for a file and for nothing.
    pub body: Value,
}

struct World {
    now: Timestamp,
    /// Makes every `updatedAt` differ, also while the time stands still.
    saves: i64,
    token_works: bool,
    needs_access: bool,
    records: Vec<Record>,
    changes: Vec<Value>,
    /// By officer and `Idempotency-Key`: the request that came with it, and the record's ID.
    keys: HashMap<(String, String), (Vec<u8>, String)>,
    failures: VecDeque<(Option<String>, Failure)>,
    requests: Vec<Request>,
    unexpected: Vec<String>,
}

type Shared = Arc<Mutex<World>>;

fn lock(shared: &Shared) -> MutexGuard<'_, World> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts empty. Its records are JSON, as in its answers: name only the fields that matter to a test.
pub struct SimulatedDashboard {
    world: Shared,
    address: String,
    _server: Server,
}

impl SimulatedDashboard {
    pub const TOKEN: &'static str = "synthetic-dashboard-token";
    pub const ACCESS_ID: &'static str = "synthetic-access-id";
    pub const ACCESS_SECRET: &'static str = "synthetic-access-secret";

    pub fn start() -> Self {
        let world = Arc::new(Mutex::new(World {
            now: "2026-12-26T12:00:00Z".parse().unwrap(),
            saves: 0,
            token_works: true,
            needs_access: false,
            records: Vec::new(),
            changes: Vec::new(),
            keys: HashMap::new(),
            failures: VecDeque::new(),
            requests: Vec::new(),
            unexpected: Vec::new(),
        }));
        let mut address = String::new();
        let server = Server::start(|own| {
            address = own;
            Router::new().fallback(routes::respond).with_state(Arc::clone(&world))
        });
        Self { world, address, _server: server }
    }

    /// For [`DobbyProcess::new`](crate::DobbyProcess::new). The token goes in `DASHBOARD_TOKEN_FILE`.
    pub fn settings(&self) -> String {
        format!("[dashboard]\nurl = '{}'\n", self.address)
    }

    pub fn url(&self) -> &str {
        &self.address
    }

    /// Give it the same time as the program. It decides which events are over.
    pub fn set_time(&self, time: &str) {
        lock(&self.world).now = time.parse().unwrap();
    }

    /// From now on, Cloudflare Access wants [`ACCESS_ID`](Self::ACCESS_ID) and
    /// [`ACCESS_SECRET`](Self::ACCESS_SECRET).
    pub fn put_behind_access(&self) {
        lock(&self.world).needs_access = true;
    }

    /// As when an admin revokes Dobby's token.
    pub fn revoke_token(&self) {
        lock(&self.world).token_works = false;
    }

    /// Adds an active officer who finished setting up, and returns their ID on the dashboard.
    pub fn officer(&self, person: UserId, name: &str) -> String {
        let person = person.to_string();
        lock(&self.world).add("officer", None, &json!({"discordId": person, "name": name}))
    }

    /// Adds an officer who has not finished setting up their account.
    pub fn new_officer(&self, person: UserId, name: &str) -> String {
        let id = self.officer(person, name);
        self.edit(&id, &json!({"pending": true}));
        id
    }

    /// Published, without a time unless `fields` has one.
    pub fn event(&self, name: &str, fields: &Value) -> String {
        self.add("event", "name", name, fields)
    }

    pub fn program(&self, name: &str, fields: &Value) -> String {
        self.add("program", "name", name, fields)
    }

    pub fn project(&self, name: &str, fields: &Value) -> String {
        self.add("project", "name", name, fields)
    }

    /// A single meeting that was made in the dashboard. `"editable": false` makes it another kind.
    pub fn meeting(&self, title: &str, fields: &Value) -> String {
        self.add("meeting", "title", title, fields)
    }

    fn add(&self, kind: &'static str, called: &str, name: &str, fields: &Value) -> String {
        let mut fields = fields.clone();
        fields[called] = name.into();
        lock(&self.world).add(kind, None, &fields)
    }

    /// Changes a record as someone does in the dashboard, such as an approver a request's `status`
    /// and `comment`. An officer with `"active": false` has left.
    pub fn edit(&self, id: &str, fields: &Value) {
        assert!(lock(&self.world).change(id, fields), "there is no {id}");
    }

    pub fn delete(&self, id: &str) {
        assert!(lock(&self.world).delete(id), "there is no {id}");
    }

    /// What the dashboard has saved under this ID, `None` when it is deleted.
    pub fn record(&self, id: &str) -> Option<Value> {
        lock(&self.world).record(id).map(|record| record.fields.clone())
    }

    /// The IDs of all purchase requests, oldest first.
    pub fn purchases(&self) -> Vec<String> {
        self.ids("purchase_request")
    }

    /// The IDs of all design requests, oldest first.
    pub fn designs(&self) -> Vec<String> {
        self.ids("design_request")
    }

    /// The IDs of all meetings, oldest first.
    pub fn meetings(&self) -> Vec<String> {
        self.ids("meeting")
    }

    fn ids(&self, kind: &str) -> Vec<String> {
        lock(&self.world).all(kind).map(|record| record.id().to_owned()).collect()
    }

    /// The next request fails like this, whichever it is.
    pub fn fail_next(&self, failure: Failure) {
        lock(&self.world).failures.push_back((None, failure));
    }

    /// The next request fails like this whose method and path begin with `start`, such as
    /// `POST purchase-requests`. For a test that can't know what the program asks in between.
    pub fn fail_when(&self, start: &str, failure: Failure) {
        lock(&self.world).failures.push_back((Some(start.into()), failure));
    }

    pub fn requests(&self) -> Vec<Request> {
        lock(&self.world).requests.clone()
    }

    /// Those that change something, also when they were refused.
    pub fn writes(&self) -> Vec<Request> {
        self.requests().into_iter().filter(|request| request.method != "GET").collect()
    }

    /// Waits for a request whose method and path begin with `start`.
    pub fn wait_for_request(&self, start: &str) -> Request {
        let fits = |request: &Request| begins(&request.method, &request.path, start);
        let find = || self.requests().into_iter().find(fits);
        wait_for(find).unwrap_or_else(|| panic!("no request {start:?} came"))
    }

    /// Requests that no working client makes: a wrong token, an unknown route or field, a missing or
    /// reused key. Not what a person can cause, such as a conflict.
    pub fn unexpected(&self) -> Vec<String> {
        lock(&self.world).unexpected.clone()
    }
}

fn begins(method: &str, path: &str, start: &str) -> bool {
    format!("{method} {path}").starts_with(start)
}

impl World {
    /// A time that no other save had, in the dashboard's form.
    fn save_time(&mut self) -> String {
        self.saves += 1;
        let time = self.now + SignedDuration::from_millis(self.saves);
        time.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
    }
}
