//! The [`Discord`] port, over Discord's REST interface.

use super::{
    access::{Person, Server},
    error::{list, one, send},
    render::{Rendered, render},
};
use async_trait::async_trait;
use dobby_app::{command::attachment, http::Http};
use dobby_core::{
    Error, ErrorKind, Result,
    clock::Clock,
    ids::{ChannelId, GuildId, MessageId, RoleId, UserId},
    output::Message,
    ports::discord::{
        Attachment, ChannelInfo, ChannelPlace, Destination, Discord, Member, MessageRange,
        MessageRef, PostedMessage, RoleInfo, ThreadInfo,
    },
    visibility::{ChannelAccess, Place, VisibleChannels},
};
use jiff::{SignedDuration, Timestamp};
use reqwest::Method;
use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::sync::OnceCell;
use twilight_http::Client;
use twilight_model::{
    channel::{
        Channel, ChannelType, Message as DiscordMessage,
        message::MessageType,
        thread::{AutoArchiveDuration, ThreadsListing},
    },
    guild::Member as DiscordMember,
    id::Id,
    util::Timestamp as DiscordTime,
};
use url::Url;

/// The longest name of a thread.
const MAX_NAME_CHARS: usize = 100;
/// The most messages or archived threads Discord returns at once.
const PAGE: u16 = 100;
/// For a whole file.
const DOWNLOAD: Duration = Duration::from_secs(60);
/// How long Dobby goes on trusting that it may read a channel itself. A person's access is asked for
/// every time.
const OWN_ACCESS: SignedDuration = SignedDuration::from_mins(1);
/// Where Discord keeps the files people attach.
const FILE_HOSTS: [&str; 2] = ["cdn.discordapp.com", "media.discordapp.net"];

/// What a channel or thread is. Asked for once and then remembered: the server and the parent never
/// change, nor does the kind of a thread. The kind of a channel can, so [`Rest::ask`] for that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Known {
    pub kind: ChannelType,
    pub guild: Option<GuildId>,
    /// Of a thread.
    pub parent: Option<ChannelId>,
    /// Who started the thread.
    pub starter: Option<UserId>,
}

impl Known {
    fn of(channel: &Channel) -> Self {
        let parent = channel.parent_id.filter(|_| channel.kind.is_thread());
        Self {
            kind: channel.kind,
            guild: channel.guild_id.map(|guild| GuildId::new(guild.get())),
            parent: parent.map(|parent| ChannelId::new(parent.get())),
            starter: starter(channel),
        }
    }
}

/// Who started a thread, which never changes.
fn starter(channel: &Channel) -> Option<UserId> {
    let owner = channel.owner_id.filter(|_| channel.kind.is_thread());
    owner.map(|person| UserId::new(person.get()))
}

pub struct Rest {
    http: Arc<Client>,
    guild: GuildId,
    clock: Arc<dyn Clock>,
    files: Http,
    /// Another address than Discord's own, in tests. Files may come from there then.
    file_origin: Option<Url>,
    me: OnceCell<UserId>,
    known: Mutex<HashMap<ChannelId, Known>>,
    /// The channels of people's DMs.
    dms: Mutex<HashMap<UserId, ChannelId>>,
    /// What Dobby itself may do, for [`OWN_ACCESS`].
    own: Mutex<Option<Arc<Own>>>,
}

struct Own {
    asked_at: Timestamp,
    server: Server,
    dobby: Person,
}

fn id<T>(number: u64) -> Result<Id<T>> {
    Id::new_checked(number).ok_or(Error::new(ErrorKind::InvalidInput, "reading a Discord ID"))
}

pub fn time(time: DiscordTime) -> Timestamp {
    // Discord's times are of this century, so they fit.
    Timestamp::from_microsecond(time.as_micros()).unwrap_or_default()
}

fn lock<T>(shared: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether Discord made it, such as "Sam joined the server".
pub fn is_system(message: &DiscordMessage) -> bool {
    !matches!(
        message.kind,
        MessageType::Regular
            | MessageType::Reply
            | MessageType::ChatInputCommand
            | MessageType::ContextMenuCommand
    )
}

/// Turns "it isn't there" into `None`.
fn found<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

impl Rest {
    pub fn new(
        http: Arc<Client>,
        guild: GuildId,
        clock: Arc<dyn Clock>,
        file_origin: Option<Url>,
    ) -> Result<Self> {
        Ok(Self {
            http,
            guild,
            clock,
            files: Http::new(DOWNLOAD)?,
            file_origin,
            me: OnceCell::new(),
            known: Mutex::default(),
            dms: Mutex::default(),
            own: Mutex::default(),
        })
    }

    async fn me(&self) -> Result<UserId> {
        let ask = async || {
            let me = one("asking Discord who Dobby is", self.http.current_user()).await?;
            Ok(UserId::new(me.id.get()))
        };
        self.me.get_or_try_init(ask).await.copied()
    }

    /// `NotFound` if there is no such channel.
    pub async fn known(&self, channel: ChannelId) -> Result<Known> {
        if let Some(known) = lock(&self.known).get(&channel) {
            return Ok(*known);
        }
        self.ask(channel).await
    }

    /// The same as it is now.
    async fn ask(&self, channel: ChannelId) -> Result<Known> {
        let asked = one("reading a channel", self.http.channel(id(channel.get())?)).await?;
        let known = Known::of(&asked);
        lock(&self.known).insert(channel, known);
        Ok(known)
    }

    /// Where a message is that Discord just sent: a thread's message follows its channel's rules, and
    /// the event doesn't name that channel. `None` for a DM.
    pub async fn place_of(&self, message: &DiscordMessage) -> Result<Option<Known>> {
        if message.guild_id.is_none() {
            return Ok(None);
        }
        self.known(ChannelId::new(message.channel_id.get())).await.map(Some)
    }

    async fn server(&self) -> Result<Server> {
        let guild = id(self.guild.get())?;
        let (server, channels) = tokio::try_join!(
            one("reading the server", self.http.guild(guild)),
            list("reading the channels", self.http.guild_channels(guild)),
        )?;
        Ok(Server::new(&server, channels))
    }

    /// Where a remembered channel or thread belongs now. The channel whose rules count, and what
    /// kind of place it is; `None` when Discord doesn't say.
    async fn place(
        &self,
        server: &Server,
        channel: ChannelId,
        reader: Option<UserId>,
    ) -> Result<Option<(ChannelId, Place)>> {
        if server.has(channel) {
            return Ok(Some((channel, Place::Channel)));
        }
        let known = match self.known(channel).await {
            Ok(known) => known,
            // Dobby can't see it, or it is gone.
            Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotAllowed) => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let Some(parent) = known.parent else { return Ok(None) };
        let place = match known.kind {
            ChannelType::PublicThread | ChannelType::AnnouncementThread => Place::PublicThread,
            ChannelType::PrivateThread => {
                let Some(reader) = reader else { return Ok(None) };
                let asked = self.http.thread_member(id(channel.get())?, id(reader.get())?);
                let member = match found(one("reading a thread's member", asked).await) {
                    Ok(member) => member,
                    Err(error) if error.kind() == ErrorKind::NotAllowed => None,
                    Err(error) => return Err(error),
                };
                Place::PrivateThread { is_member: member.is_some(), manage_threads: false }
            }
            _ => return Ok(None),
        };
        Ok(Some((parent, place)))
    }

    /// Where each of them belongs now, with its [`place`](Self::place). Leaves out what Discord doesn't
    /// say.
    async fn places(
        &self,
        server: &Server,
        among: &[ChannelPlace],
        reader: Option<UserId>,
    ) -> Result<Vec<(ChannelId, ChannelId, Place)>> {
        // Five at a time: one after the other, hundreds of threads would take too long.
        let (waiting, found) = (Mutex::new(among.iter()), Mutex::new(vec![]));
        let some = || self.some_places(server, &waiting, &found, reader);
        tokio::try_join!(some(), some(), some(), some(), some())?;
        Ok(found.into_inner().unwrap_or_else(PoisonError::into_inner))
    }

    async fn some_places(
        &self,
        server: &Server,
        waiting: &Mutex<std::slice::Iter<'_, ChannelPlace>>,
        found: &Mutex<Vec<(ChannelId, ChannelId, Place)>>,
        reader: Option<UserId>,
    ) -> Result<()> {
        loop {
            let Some(asked) = lock(waiting).next() else { return Ok(()) };
            // Discord says which channel a thread belongs to; what Dobby remembers doesn't count.
            if let Some((channel, place)) = self.place(server, asked.id, reader).await? {
                lock(found).push((asked.id, channel, place));
            }
        }
    }

    /// A thread's channel, and whether the thread is private. `None` if Dobby can't see one like that.
    async fn thread(&self, channel: ChannelId) -> Result<Option<(ChannelId, bool)>> {
        let known = match self.known(channel).await {
            Ok(known) => known,
            Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotAllowed) => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let is_private = match known.kind {
            ChannelType::PublicThread | ChannelType::AnnouncementThread => false,
            ChannelType::PrivateThread => true,
            _ => return Ok(None),
        };
        Ok(known.parent.map(|parent| (parent, is_private)))
    }

    /// Who is in a private thread, or `None` if that isn't certain.
    async fn members_of(&self, thread: ChannelId) -> Result<Option<Vec<UserId>>> {
        /// Discord may leave out those beyond this many.
        const AT_MOST: usize = 100;
        let asked = self.http.thread_members(id(thread.get())?);
        Ok(match list("reading a thread's members", asked).await {
            Ok(members) if members.len() >= AT_MOST => None,
            Ok(members) => {
                members.iter().map(|member| Some(UserId::new(member.user_id?.get()))).collect()
            }
            Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotAllowed) => {
                None
            }
            Err(error) => return Err(error),
        })
    }

    async fn asked_member(&self, person: UserId) -> Result<Option<DiscordMember>> {
        let asked = self.http.guild_member(id(self.guild.get())?, id(person.get())?);
        found(one("reading a member", asked).await)
    }

    /// The server and someone in it, as they are now.
    async fn server_and(&self, person: UserId) -> Result<Option<(Server, Person)>> {
        let (server, member) = tokio::try_join!(self.server(), self.asked_member(person))?;
        let Some(member) = member else { return Ok(None) };
        let silenced_until = member.communication_disabled_until.map(time);
        let person = Person {
            user: person,
            roles: member.roles.iter().map(|role| RoleId::new(role.get())).collect(),
            is_silenced: silenced_until.is_some_and(|until| until > self.clock.now()),
        };
        Ok(Some((server, person)))
    }

    /// Whether Dobby itself, `me`, may read a channel. Every comparison ends with an empty page, so a
    /// yes may be a minute old. A no is always asked for again.
    async fn dobby_can_read(&self, me: UserId, channel: ChannelId) -> Result<bool> {
        let now = self.clock.now();
        let kept = lock(&self.own).clone();
        let is_recent = |own: &Arc<Own>| {
            let age = now.duration_since(own.asked_at);
            age >= SignedDuration::ZERO && age < OWN_ACCESS
        };
        if let Some(own) = kept.filter(is_recent)
            && self.own_reads(&own, channel).await?
        {
            return Ok(true);
        }
        let Some((server, dobby)) = self.server_and(me).await? else { return Ok(false) };
        let own = Arc::new(Own { asked_at: now, server, dobby });
        *lock(&self.own) = Some(Arc::clone(&own));
        self.own_reads(&own, channel).await
    }

    async fn own_reads(&self, own: &Own, channel: ChannelId) -> Result<bool> {
        let place = self.place(&own.server, channel, Some(own.dobby.user)).await?;
        Ok(place.is_some_and(|(channel, place)| {
            own.server.access(&own.dobby, channel, place).can_read()
        }))
    }

    async fn dm(&self, person: UserId) -> Result<ChannelId> {
        if let Some(channel) = lock(&self.dms).get(&person) {
            return Ok(*channel);
        }
        let asked = self.http.create_private_channel(id(person.get())?);
        let channel = ChannelId::new(one("opening a DM", asked).await?.id.get());
        lock(&self.dms).insert(person, channel);
        Ok(channel)
    }

    async fn send_part(&self, channel: ChannelId, part: &Rendered) -> Result<MessageId> {
        let request = self.http.create_message(id(channel.get())?);
        let request = request
            .content(&part.content)
            .components(&part.components)
            .allowed_mentions(Some(&part.allowed_mentions))
            .flags(part.flags)
            .attachments(&part.files);
        Ok(MessageId::new(one("sending a message", request).await?.id.get()))
    }

    /// The message in Dobby's own form. `me` is Dobby.
    pub fn posted(message: &DiscordMessage, known: Option<Known>, me: UserId) -> PostedMessage {
        let member = message.member.as_ref();
        let name = member.and_then(|member| member.nick.as_ref());
        let name = name.or(message.author.global_name.as_ref()).unwrap_or(&message.author.name);
        let guild = message.guild_id.map(|guild| GuildId::new(guild.get()));
        PostedMessage {
            at: MessageRef {
                channel: ChannelId::new(message.channel_id.get()),
                message: MessageId::new(message.id.get()),
            },
            guild: guild.or(known.and_then(|known| known.guild)),
            parent: known.and_then(|known| known.parent),
            author: UserId::new(message.author.id.get()),
            author_name: name.as_str().into(),
            author_roles: member
                .map(|member| member.roles.iter().map(|role| RoleId::new(role.get())).collect()),
            author_is_bot: message.author.bot || message.webhook_id.is_some(),
            is_system: is_system(message),
            in_dobbys_thread: known.and_then(|known| known.starter) == Some(me),
            mentions_dobby: message.mentions.iter().any(|person| person.id.get() == me.get()),
            reply_to: message
                .reference
                .as_ref()
                .and_then(|reply| reply.message_id)
                .map(|id| MessageId::new(id.get())),
            sent_at: time(message.timestamp),
            edited_at: message.edited_timestamp.map(time),
            content: message.content.as_str().into(),
            attachments: message.attachments.iter().map(attachment).collect(),
        }
    }

    /// The archived threads of one kind that were archived since then, page by page.
    async fn archived(
        &self,
        channel: ChannelId,
        since: Timestamp,
        private: bool,
    ) -> Result<Vec<Channel>> {
        let context = "listing archived threads";
        let channel = id(channel.get())?;
        let mut all = vec![];
        let mut before: Option<String> = None;
        loop {
            // The newest come first.
            let page: ThreadsListing = if private {
                let request = self.http.private_archived_threads(channel).limit(PAGE.into());
                match &before {
                    Some(before) => one(context, request.before(before)).await?,
                    None => one(context, request).await?,
                }
            } else {
                let request = self.http.public_archived_threads(channel).limit(PAGE.into());
                match &before {
                    Some(before) => one(context, request.before(before)).await?,
                    None => one(context, request).await?,
                }
            };
            let archived =
                |thread: &Channel| Some(thread.thread_metadata.as_ref()?.archive_timestamp);
            let last = page.threads.last().and_then(archived);
            let size = page.threads.len();
            let is_recent = |thread: &Channel| archived(thread).is_some_and(|at| time(at) >= since);
            all.extend(page.threads.into_iter().filter(is_recent));
            let next = last.map(|at| at.iso_8601().to_string());
            let goes_on = page.has_more.unwrap_or(false) && size > 0 && next != before;
            if !goes_on || last.is_none_or(|at| time(at) < since) {
                return Ok(all);
            }
            before = next;
        }
    }

    /// The archived private threads that Dobby is in, for a channel whose threads it does not manage.
    async fn joined_archived(&self, channel: ChannelId, since: Timestamp) -> Result<Vec<Channel>> {
        let channel = id(channel.get())?;
        let mut all: Vec<Channel> = vec![];
        let mut before = None;
        loop {
            let request = self.http.joined_private_archived_threads(channel).limit(PAGE.into());
            let request = if let Some(before) = before { request.before(before) } else { request };
            let page: ThreadsListing = one("listing archived threads", request).await?;
            // These come in the order of their IDs, not of when they were archived.
            let next = page.threads.last().map(|thread| thread.id);
            all.extend(page.threads.into_iter().filter(|thread| {
                let metadata = thread.thread_metadata.as_ref();
                metadata.is_some_and(|data| time(data.archive_timestamp) >= since)
            }));
            if !page.has_more.unwrap_or(false) || next.is_none() || next == before {
                return Ok(all);
            }
            before = next;
        }
    }
}

#[async_trait]
impl Discord for Rest {
    async fn send(&self, to: Destination, message: &Message) -> Result<MessageRef> {
        let channel = match to {
            Destination::Channel(channel) => channel,
            Destination::Person(person) => self.dm(person).await?,
        };
        let mut last = None;
        for part in render(message) {
            match self.send_part(channel, &part).await {
                Ok(message) => last = Some(MessageRef { channel, message }),
                // The first parts are there, so it did have an effect.
                Err(error) if last.is_some() && error.kind().had_no_effect() => {
                    return Err(error.with_kind(ErrorKind::Unsure));
                }
                Err(error) => return Err(error),
            }
        }
        last.ok_or(Error::new(ErrorKind::InvalidInput, "sending a message"))
    }

    async fn edit(&self, at: MessageRef, message: &Message) -> Result<()> {
        let context = "editing a message";
        let parts = render(message);
        let [part] = &parts[..] else {
            return Err(Error::new(ErrorKind::InvalidInput, context));
        };
        let request = self.http.update_message(id(at.channel.get())?, id(at.message.get())?);
        let request = request
            .content(Some(&part.content))
            .components(Some(&part.components))
            .allowed_mentions(Some(&part.allowed_mentions))
            .flags(part.flags);
        // Without new files, the old ones stay.
        let request =
            if part.files.is_empty() { request } else { request.attachments(&part.files) };
        send(context, request).await
    }

    async fn member(&self, person: UserId) -> Result<Option<Member>> {
        Ok(self.asked_member(person).await?.map(|member| {
            let name = member.nick.as_ref().or(member.user.global_name.as_ref());
            Member {
                user: person,
                display_name: name.unwrap_or(&member.user.name).as_str().into(),
                roles: member.roles.iter().map(|role| RoleId::new(role.get())).collect(),
            }
        }))
    }

    async fn visible_channels(
        &self,
        person: UserId,
        among: &[ChannelPlace],
    ) -> Result<VisibleChannels> {
        if among.is_empty() {
            return Ok(VisibleChannels::default());
        }
        let Some((server, person)) = self.server_and(person).await? else {
            return Ok(VisibleChannels::default());
        };
        let places = self.places(&server, among, Some(person.user)).await?.into_iter();
        let access =
            places.map(|(asked, channel, place)| (asked, server.access(&person, channel, place)));
        Ok(VisibleChannels::from_access(access))
    }

    async fn visible_to_all_of(
        &self,
        audience: ChannelId,
        among: &[ChannelPlace],
    ) -> Result<VisibleChannels> {
        if among.is_empty() {
            return Ok(VisibleChannels::default());
        }
        let server = self.server().await?;
        // Whoever reads a private thread also reads its channel's rules, so those would do; but a
        // digest has no business there.
        let Some((audience, _)) = self.place(&server, audience, None).await? else {
            return Ok(VisibleChannels::default());
        };
        let places = self.places(&server, among, None).await?.into_iter();
        let shared =
            places.filter(|(_, channel, _)| server.all_viewers_can_read(audience, *channel));
        let access = shared.map(|(asked, _, place)| {
            (asked, ChannelAccess { view_channel: true, read_message_history: true, place })
        });
        Ok(VisibleChannels::from_access(access))
    }

    async fn roles_can_read(&self, channel: ChannelId, roles: &BTreeSet<RoleId>) -> Result<bool> {
        let server = self.server().await?;
        // Without a reader, a private thread has no place.
        let Some((channel, place)) = self.place(&server, channel, None).await? else {
            return Ok(false);
        };
        Ok(!roles.is_empty()
            && roles.iter().all(|role| server.role_can_read(*role, channel, place)))
    }

    async fn seen_only_by(&self, channel: ChannelId, roles: &BTreeSet<RoleId>) -> Result<bool> {
        let server = self.server().await?;
        let place =
            if server.has(channel) { Some((channel, false)) } else { self.thread(channel).await? };
        let Some((parent, is_private)) = place else { return Ok(false) };
        let Some(mut viewers) = server.viewers(parent) else { return Ok(false) };
        if !viewers.roles.is_subset(roles) {
            return Ok(false);
        }
        if is_private {
            let Some(members) = self.members_of(channel).await? else { return Ok(false) };
            viewers.people.extend(members);
        }
        for person in viewers.people {
            // Someone who left sees nothing.
            if let Some(member) = self.asked_member(person).await?
                && !member.user.bot
                && !member.roles.iter().any(|role| roles.contains(&RoleId::new(role.get())))
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    async fn can_write(&self, channel: ChannelId) -> Result<bool> {
        let me = self.me().await?;
        let Some((server, dobby)) = self.server_and(me).await? else { return Ok(false) };
        Ok(server.can_write(&dobby, channel))
    }

    async fn message(&self, at: MessageRef) -> Result<Option<PostedMessage>> {
        let asked = self.http.message(id(at.channel.get())?, id(at.message.get())?);
        let Some(message) = found(one("reading a message", asked).await)? else {
            return Ok(None);
        };
        let known = self.known(at.channel).await?;
        Ok(Some(Self::posted(&message, Some(known), self.me().await?)))
    }

    async fn messages(
        &self,
        channel: ChannelId,
        range: MessageRange,
    ) -> Result<Vec<PostedMessage>> {
        let context = "reading a channel's messages";
        let request = self.http.channel_messages(id(channel.get())?).limit(PAGE);
        let mut messages = match range {
            MessageRange::Latest => list(context, request).await?,
            MessageRange::Before(message) => {
                list(context, request.before(id(message.get())?)).await?
            }
            MessageRange::After(message) => {
                list(context, request.after(id(message.get())?)).await?
            }
        };
        let (known, me) = tokio::try_join!(self.known(channel), self.me())?;
        // Discord answers an empty list when Dobby may not read the history.
        if messages.is_empty() && known.guild.is_some() && !self.dobby_can_read(me, channel).await?
        {
            return Err(Error::new(ErrorKind::NotAllowed, context));
        }
        messages.sort_by_key(|message| message.id);
        Ok(messages.iter().map(|message| Self::posted(message, Some(known), me)).collect())
    }

    async fn download(&self, file: &Attachment, max_bytes: u64) -> Result<Vec<u8>> {
        let context = "downloading a file";
        let refused = |kind| Error::new(kind, context);
        if file.bytes > max_bytes {
            return Err(refused(ErrorKind::InvalidInput));
        }
        let url = Url::parse(file.url.expose()).map_err(|_| refused(ErrorKind::InvalidInput))?;
        let is_discords = url.scheme() == "https"
            && url.host_str().is_some_and(|host| FILE_HOSTS.contains(&host));
        let is_simulated =
            self.file_origin.as_ref().is_some_and(|origin| origin.origin() == url.origin());
        if !is_discords && !is_simulated {
            return Err(refused(ErrorKind::NotAllowed));
        }
        let request = self.files.request(Method::GET, url.as_str());
        Http::bytes(context, request, max_bytes).await
    }

    async fn channels(&self) -> Result<Vec<ChannelInfo>> {
        let asked = self.http.guild_channels(id(self.guild.get())?);
        let channels = list("reading the channels", asked).await?;
        let name = |channel: &Channel| channel.name.clone().unwrap_or_default().into();
        let category = |channel: &Channel| {
            let parent = channel.parent_id?;
            channels.iter().find(|other| other.id == parent).map(name)
        };
        let has_messages = |channel: &&Channel| {
            matches!(
                channel.kind,
                ChannelType::GuildText
                    | ChannelType::GuildAnnouncement
                    | ChannelType::GuildForum
                    | ChannelType::GuildMedia
                    | ChannelType::GuildVoice
                    | ChannelType::GuildStageVoice
            )
        };
        let info = |channel: &Channel| ChannelInfo {
            id: ChannelId::new(channel.id.get()),
            name: name(channel),
            category: category(channel),
        };
        Ok(channels.iter().filter(has_messages).map(info).collect())
    }

    async fn threads(&self, channel: ChannelId, since: Timestamp) -> Result<Vec<ThreadInfo>> {
        let has_private = match self.ask(channel).await?.kind {
            ChannelType::GuildText => true,
            ChannelType::GuildAnnouncement | ChannelType::GuildForum | ChannelType::GuildMedia => {
                false
            }
            _ => return Ok(vec![]),
        };
        // The open ones first: a thread that is archived meanwhile is then in both lists, not in none.
        let asked = self.http.active_threads(id(self.guild.get())?);
        let mut threads = one("listing threads", asked).await?.threads;
        threads.retain(|thread| thread.parent_id.is_some_and(|id| id.get() == channel.get()));
        threads.extend(self.archived(channel, since, false).await?);
        if has_private {
            threads.extend(match self.archived(channel, since, true).await {
                Err(error) if error.kind() == ErrorKind::NotAllowed => {
                    self.joined_archived(channel, since).await?
                }
                other => other?,
            });
        }
        let me = self.me().await?;
        let mut found: Vec<_> = threads
            .iter()
            .map(|thread| ThreadInfo {
                place: ChannelPlace { id: ChannelId::new(thread.id.get()), parent: Some(channel) },
                is_dobbys: starter(thread) == Some(me),
            })
            .collect();
        found.sort_by_key(|thread| thread.place.id);
        found.dedup();
        Ok(found)
    }

    async fn roles(&self) -> Result<Vec<RoleInfo>> {
        let roles = list("reading the roles", self.http.roles(id(self.guild.get())?)).await?;
        // Everyone has the role with the server's own ID, and Discord never lists it for a member.
        let real = roles.iter().filter(|role| role.id.get() != self.guild.get());
        let info = |role: &twilight_model::guild::Role| RoleInfo {
            id: RoleId::new(role.id.get()),
            name: role.name.as_str().into(),
        };
        Ok(real.map(info).collect())
    }

    async fn create_thread(&self, channel: ChannelId, name: &str) -> Result<ChannelId> {
        let kind = match self.ask(channel).await?.kind {
            ChannelType::GuildAnnouncement => ChannelType::AnnouncementThread,
            _ => ChannelType::PublicThread,
        };
        let name: String = name.chars().take(MAX_NAME_CHARS).collect();
        let asked = self.http.create_thread(id(channel.get())?, &name, kind);
        Ok(ChannelId::new(one("starting a thread", asked).await?.id.get()))
    }

    async fn thread_on(&self, message: MessageRef, name: &str) -> Result<ChannelId> {
        let name: String = name.chars().take(MAX_NAME_CHARS).collect();
        let (channel, message) = (id(message.channel.get())?, message.message.get());
        let request = self.http.create_thread_from_message(channel, id(message)?, &name);
        let request = request.auto_archive_duration(AutoArchiveDuration::Day);
        let Err(error) = one("starting a thread on a message", request).await else {
            return Ok(ChannelId::new(message));
        };
        // Such a thread has its message's ID. It may be there already, or the answer got lost.
        let thread = ChannelId::new(message);
        self.ask(thread).await.map_or(Err(error), |_| Ok(thread))
    }

    async fn archive_thread(&self, thread: ChannelId) -> Result<()> {
        let request = self.http.update_thread(id(thread.get())?).archived(true);
        send("archiving a thread", request).await
    }
}

#[cfg(test)]
mod tests;
