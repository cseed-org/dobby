//! What Dobby does with an event from Discord.

use crate::{App, feature::EventListener};
use dobby_core::{
    Error, ErrorKind, Result,
    ports::discord::{DiscordEvent, MessageRef},
};
use dobby_store::{MessageChange, PendingChange};
use jiff::{SignedDuration, Timestamp};
use std::{
    future::poll_fn,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::Poll,
    time::Duration,
};
use tokio::{sync::Mutex, task::JoinHandle, time::Instant};

/// For one listener and event, and for reading one message again. Later events wait meanwhile.
const TIME_LIMIT: Duration = Duration::from_secs(10);
/// Before each new try to list a change. Later events wait meanwhile.
const LIST_AGAIN: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(3)];
/// How long one round of retries goes on. Reminders wait meanwhile.
const RETRY_TIME: Duration = Duration::from_secs(2);
const COMPARE_AGAIN: SignedDuration = SignedDuration::from_mins(1);

/// Held while the listeners hear one event, and for a retry already from reading the message in
/// Discord. Otherwise a listener could hear a deletion first, and the older text after it.
///
/// Inside is when to tell the listeners to compare with Discord, if they missed something that is
/// listed nowhere.
pub(crate) type Turn = Mutex<Option<Timestamp>>;

/// Changes that are hidden, or about to be, and that the listeners still have to hear about. While
/// there is one, nothing is tried again: a retry could tell the listeners about a deletion before the
/// message itself, which may be waiting in front of it.
pub struct Hiding {
    listed: JoinHandle<Result<Vec<PendingChange>>>,
    _count: Count,
}

struct Count(Arc<AtomicUsize>);

impl Count {
    fn new(all: &Arc<AtomicUsize>) -> Self {
        all.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(all))
    }
}

impl Drop for Count {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Hiding {
    async fn listed(&mut self) -> Result<Vec<PendingChange>> {
        let broke = |_| Err(Error::internal("recording a change in Discord: it broke"));
        (&mut self.listed).await.unwrap_or_else(broke)
    }
}

impl App {
    /// Starts hiding what an edit or deletion touches. The connection calls this as soon as it hears of
    /// one, also when earlier events still wait, and passes the result to
    /// [`receive_hidden`](Self::receive_hidden) in its turn.
    pub fn hide(self: &Arc<Self>, changes: Vec<MessageChange>) -> Hiding {
        let app = Arc::clone(self);
        let listed = self.tasks.spawn(async move { app.list(changes).await });
        Hiding { listed, _count: Count::new(&self.hiding) }
    }

    /// Handles one event. The connection calls this for each event in the order they came, and waits
    /// for it before the next: a deletion must not overtake its message.
    ///
    /// An edit or deletion first hides what it touches. It stays hidden until every listener handled
    /// it, however often that has to be tried. Answering a message happens in the returned task.
    pub async fn receive(self: &Arc<Self>, event: DiscordEvent) -> Option<JoinHandle<()>> {
        let hiding = self.hide(changes(&event));
        self.receive_hidden(event, hiding).await
    }

    /// [`receive`](Self::receive), for an event whose changes are already being hidden.
    pub async fn receive_hidden(
        self: &Arc<Self>,
        event: DiscordEvent,
        mut hiding: Hiding,
    ) -> Option<JoinHandle<()>> {
        // Before waiting for the turn, so that it is hidden at once.
        let listed = hiding.listed().await;
        {
            let mut compare_at = self.turn.lock().await;
            let handled = self.hear(&event).await;
            match listed {
                Ok(changes) if handled => self.finish(&changes).await,
                _ if handled => {}
                // The list brings it again.
                Ok(changes) if !changes.is_empty() => {}
                // Repeated failures don't put it off.
                _ => {
                    compare_at.get_or_insert(self.now() + COMPARE_AGAIN);
                }
            }
        }
        let DiscordEvent::Posted(message) = event else { return None };
        let answer = self.answering.begin(message.at.message);
        if message.author_is_bot || message.is_system {
            return None;
        }
        let app = Arc::clone(self);
        Some(self.tasks.spawn(async move {
            let _answer = answer;
            // In a task of its own, so that a panic is noticed.
            let answering = tokio::spawn(async move { app.converse(message).await });
            if answering.await.is_err() {
                tracing::error!("answering a message broke");
            }
        }))
    }

    /// For a hidden edit that the connection can't describe now. It is read again a minute later.
    pub async fn try_later(&self, mut hiding: Hiding) {
        if hiding.listed().await.is_err() {
            self.compare_soon().await;
        }
    }

    /// For something the connection missed. However often it is called, the listeners compare with
    /// Discord once, a minute after the first call.
    pub async fn compare_soon(&self) {
        self.turn.lock().await.get_or_insert(self.now() + COMPARE_AGAIN);
    }

    /// Lists changes, so that what they touch is hidden. The disk may be full for a
    /// moment, so it tries more than once.
    async fn list(&self, changes: Vec<MessageChange>) -> Result<Vec<PendingChange>> {
        if changes.is_empty() || self.registry.listeners().next().is_none() {
            return Ok(vec![]);
        }
        let mut pauses = LIST_AGAIN.into_iter();
        loop {
            let error = match self.services.store.changes().begin(changes.clone(), self.now()).await
            {
                Ok(listed) => return Ok(listed),
                Err(error) => error,
            };
            tracing::error!(%error, "a change in Discord could not be recorded");
            let Some(pause) = pauses.next() else { return Err(error) };
            tokio::time::sleep(pause).await;
        }
    }

    /// Tries again what a listener could not handle, for a short time and until something fails:
    /// the rest comes in the next round. Returns whether nothing is left that is due.
    pub(crate) async fn retry_changes(&self) -> Result<bool> {
        let started = Instant::now();
        while started.elapsed() < RETRY_TIME {
            match self.retry_one().await? {
                Some(true) => {}
                Some(false) => return Ok(false),
                None => return Ok(true),
            }
        }
        Ok(false)
    }

    /// Returns whether the next one was handled, or `None` if nothing is due.
    async fn retry_one(&self) -> Result<Option<bool>> {
        let mut compare_at = self.turn.lock().await;
        if compare_at.is_some_and(|at| at <= self.now()) {
            let handled = self.hear(&DiscordEvent::Reconnected).await;
            *compare_at = (!handled).then(|| self.now() + COMPARE_AGAIN);
            return Ok(Some(handled));
        }
        // Newer events wait to be heard first.
        if self.hiding.load(Ordering::SeqCst) > 0 {
            return Ok(Some(false));
        }
        let Some(pending) = self.services.store.changes().retry(self.now()).await? else {
            return Ok(None);
        };
        let event = match pending.change {
            MessageChange::ChannelDeleted(channel) => DiscordEvent::ChannelDeleted { channel },
            MessageChange::Deleted(at) => deleted(at),
            // Only its ID was kept, so ask for the text as it is now.
            MessageChange::Edited(at) => {
                let reading = self.services.discord.message(at);
                let read = tokio::time::timeout(TIME_LIMIT, reading).await;
                let too_slow = |_| Err(Error::new(ErrorKind::Timeout, "reading a message again"));
                match read.unwrap_or_else(too_slow) {
                    Ok(Some(message)) => DiscordEvent::Edited(message),
                    Ok(None) => deleted(at),
                    Err(error) => {
                        tracing::warn!(%error, "an edited message could not be read again");
                        return Ok(Some(false));
                    }
                }
            }
        };
        let handled = self.hear(&event).await;
        if handled {
            self.finish(&[pending]).await;
        }
        Ok(Some(handled))
    }

    /// Tells every listener. One that fails does not stop the others. Returns whether none did.
    async fn hear(&self, event: &DiscordEvent) -> bool {
        let mut all_handled = true;
        for (feature, listener) in self.registry.listeners() {
            if let Err(error) = self.tell(listener, event).await {
                all_handled = false;
                tracing::error!(feature, %error, "a feature could not handle a Discord event");
            }
        }
        all_handled
    }

    async fn tell(&self, listener: &dyn EventListener, event: &DiscordEvent) -> Result<()> {
        let mut hearing = listener.hear(self, event);
        // A panic counts as a failure of this listener alone. It must not end the connection or the
        // job runner, which wait for it.
        let hearing = poll_fn(|context| {
            let poll = AssertUnwindSafe(|| hearing.as_mut().poll(context));
            catch_unwind(poll).unwrap_or_else(|_| {
                Poll::Ready(Err(Error::internal("handling a Discord event: it broke")))
            })
        });
        tokio::time::timeout(TIME_LIMIT, hearing)
            .await
            .unwrap_or_else(|_| Err(Error::internal("handling a Discord event: too slow")))
    }

    async fn finish(&self, changes: &[PendingChange]) {
        if changes.is_empty() {
            return;
        }
        if let Err(error) = self.services.store.changes().done(changes).await {
            tracing::error!(%error, "a handled change stays listed and will be tried again");
        }
    }
}

fn deleted(at: MessageRef) -> DiscordEvent {
    DiscordEvent::Deleted { channel: at.channel, messages: vec![at.message] }
}

/// What an event changes, for [`App::hide`].
pub fn changes(event: &DiscordEvent) -> Vec<MessageChange> {
    match event {
        DiscordEvent::Posted(_) | DiscordEvent::Reconnected => vec![],
        DiscordEvent::Edited(message) => vec![MessageChange::Edited(message.at)],
        DiscordEvent::Deleted { channel, messages } => {
            let at = |message: &_| MessageRef { channel: *channel, message: *message };
            messages.iter().map(|message| MessageChange::Deleted(at(message))).collect()
        }
        DiscordEvent::ChannelDeleted { channel } => vec![MessageChange::ChannelDeleted(*channel)],
    }
}
