//! Who can read a channel, from the server's roles and the channel's overwrites as Discord sent them
//! a moment ago. Whatever is missing or unknown means no.

use dobby_core::{
    ids::{ChannelId, GuildId, RoleId, UserId},
    visibility::{ChannelAccess, Place},
};
use std::collections::{BTreeMap, BTreeSet};
use twilight_model::{
    channel::{
        Channel, ChannelType,
        permission_overwrite::{PermissionOverwrite, PermissionOverwriteType},
    },
    guild::{Guild, Permissions},
};

/// The server as it is now.
pub struct Server {
    id: GuildId,
    owner: UserId,
    roles: BTreeMap<RoleId, Permissions>,
    /// Each belongs to one bot, and nobody else can have it.
    bot_roles: BTreeSet<RoleId>,
    channels: BTreeMap<ChannelId, Channel>,
}

/// Everyone who could see a channel: whoever has one of these roles, and these people. Some of them may
/// not see it after all.
#[derive(Debug, PartialEq, Eq)]
pub struct Viewers {
    pub roles: BTreeSet<RoleId>,
    pub people: BTreeSet<UserId>,
}

/// Someone in the server.
pub struct Person {
    pub user: UserId,
    pub roles: BTreeSet<RoleId>,
    /// In time-out now.
    pub is_silenced: bool,
}

impl Server {
    pub fn new(guild: &Guild, channels: Vec<Channel>) -> Self {
        let roles = guild.roles.iter().map(|role| (RoleId::new(role.id.get()), role.permissions));
        let channels =
            channels.into_iter().map(|channel| (ChannelId::new(channel.id.get()), channel));
        Self {
            id: GuildId::new(guild.id.get()),
            owner: UserId::new(guild.owner_id.get()),
            roles: roles.collect(),
            bot_roles: guild
                .roles
                .iter()
                .filter(|role| role.tags.as_ref().is_some_and(|tags| tags.bot_id.is_some()))
                .map(|role| RoleId::new(role.id.get()))
                .collect(),
            channels: channels.collect(),
        }
    }

    pub fn has(&self, channel: ChannelId) -> bool {
        self.channels.contains_key(&channel)
    }

    /// The person's permissions in a channel, or for a thread in its parent. In what kind of place
    /// they are is for the caller to say.
    pub fn access(&self, person: &Person, channel: ChannelId, place: Place) -> ChannelAccess {
        let Some(channel) = self.channels.get(&channel) else { return ChannelAccess::default() };
        let held = self.permissions(person, channel);
        let place = match place {
            Place::PrivateThread { is_member, .. } => Place::PrivateThread {
                is_member,
                manage_threads: held.contains(Permissions::MANAGE_THREADS),
            },
            other => other,
        };
        ChannelAccess {
            view_channel: held.contains(to_see(channel)),
            read_message_history: held.contains(Permissions::READ_MESSAGE_HISTORY),
            place,
        }
    }

    /// Whether someone with this role and no other can read a channel. Not for a role that is gone.
    pub fn role_can_read(&self, role: RoleId, channel: ChannelId, place: Place) -> bool {
        // Nobody has this ID, so no rule for a person fits.
        let person =
            Person { user: UserId::new(0), roles: BTreeSet::from([role]), is_silenced: false };
        self.roles.contains_key(&role) && self.access(&person, channel, place).can_read()
    }

    /// Whether someone can send messages and files in a channel, and read them again.
    pub fn can_write(&self, person: &Person, channel: ChannelId) -> bool {
        let Some(channel) = self.channels.get(&channel) else { return false };
        let holds_messages = matches!(
            channel.kind,
            ChannelType::GuildText
                | ChannelType::GuildAnnouncement
                | ChannelType::GuildVoice
                | ChannelType::GuildStageVoice
        );
        let to_write = needed(channel) | Permissions::SEND_MESSAGES | Permissions::ATTACH_FILES;
        holds_messages && self.permissions(person, channel).contains(to_write)
    }

    fn everyone(&self) -> Permissions {
        let role = self.roles.get(&RoleId::new(self.id.get()));
        role.copied().unwrap_or(Permissions::empty())
    }

    /// In Discord's order: the roles together, then the overwrites for everyone, for the roles
    /// together, and for the person.
    fn permissions(&self, person: &Person, channel: &Channel) -> Permissions {
        let roles = person.roles.iter().filter_map(|role| self.roles.get(role));
        let base = roles.fold(self.everyone(), |all, role| all | *role);
        if person.user == self.owner || base.contains(Permissions::ADMINISTRATOR) {
            return Permissions::all();
        }
        // Discord always sends them for a server's channel.
        let Some(overwrites) = &channel.permission_overwrites else { return Permissions::empty() };
        if overwrites.iter().any(|overwrite| self.who(overwrite).is_none()) {
            return Permissions::empty();
        }
        let mut held = base;
        for step in [Who::Everyone, Who::Role, Who::Member] {
            let (mut allow, mut deny) = (Permissions::empty(), Permissions::empty());
            for overwrite in overwrites {
                let id = overwrite.id.get();
                let applies = match step {
                    Who::Everyone => true,
                    Who::Role => person.roles.contains(&RoleId::new(id)),
                    Who::Member => id == person.user.get(),
                };
                if applies && self.who(overwrite) == Some(step) {
                    allow |= overwrite.allow;
                    deny |= overwrite.deny;
                }
            }
            held = (held - deny) | allow;
        }
        // A time-out leaves only these, whatever the rules say.
        let left = Permissions::VIEW_CHANNEL | Permissions::READ_MESSAGE_HISTORY;
        if person.is_silenced { held & left } else { held }
    }

    fn who(&self, overwrite: &PermissionOverwrite) -> Option<Who> {
        match overwrite.kind {
            PermissionOverwriteType::Role if overwrite.id.get() == self.id.get() => {
                Some(Who::Everyone)
            }
            PermissionOverwriteType::Role => Some(Who::Role),
            PermissionOverwriteType::Member => Some(Who::Member),
            _ => None,
        }
    }

    /// `None` if anyone could see it, or if that isn't clear.
    pub fn viewers(&self, channel: ChannelId) -> Option<Viewers> {
        let rules = self.channels.get(&channel)?.permission_overwrites.as_deref()?;
        if rules.iter().any(|rule| self.who(rule).is_none()) {
            return None;
        }
        let view = Permissions::VIEW_CHANNEL;
        let everyone = (Who::Everyone, self.id.get());
        let allowed = self.named(rules, |rule| rule.allow.contains(view));
        let is_closed = self.named(rules, |rule| rule.deny.contains(view)).contains(&everyone);
        let base = self.everyone();
        if allowed.contains(&everyone)
            || base.contains(Permissions::ADMINISTRATOR)
            || base.contains(view) && !is_closed
        {
            return None;
        }
        let by_itself = |held: &Permissions| {
            held.contains(Permissions::ADMINISTRATOR) || held.contains(view) && !is_closed
        };
        let mut roles: BTreeSet<_> =
            self.roles.iter().filter(|(_, held)| by_itself(held)).map(|(id, _)| *id).collect();
        let mut people = BTreeSet::from([self.owner]);
        for (who, id) in allowed {
            match who {
                Who::Everyone => {}
                Who::Role => {
                    roles.insert(RoleId::new(id));
                }
                Who::Member => {
                    people.insert(UserId::new(id));
                }
            }
        }
        Some(Viewers { roles: &roles - &self.bot_roles, people })
    }

    /// Whether everyone who sees `audience` can certainly read `other` too. Someone who sees a channel
    /// gets its new messages, also when they may not read its history. It compares the rules of the two
    /// channels instead of asking for every person, which would need a list of all the members. When the
    /// rules differ in a way that it can't follow, the answer is no.
    pub fn all_viewers_can_read(&self, audience: ChannelId, other: ChannelId) -> bool {
        let find = |id| {
            let channel = self.channels.get(&id)?;
            Some((channel, channel.permission_overwrites.as_deref()?))
        };
        let (Some((from, from_rules)), Some((to, to_rules))) = (find(audience), find(other)) else {
            return false;
        };
        // Someone in time-out sees the audience's channel but can't join a voice channel, and the rules
        // don't say who that is.
        if audience != other && needed(to).contains(Permissions::CONNECT) {
            return false;
        }
        needed(to).iter().all(|bit| {
            // What they have for certain.
            let held = if to_see(from).contains(bit) { bit } else { Permissions::VIEW_CHANNEL };
            self.implies((held, from_rules), (bit, to_rules))
        })
    }

    /// Whether everyone who has one permission by some rules has the other by the other rules.
    fn implies(
        &self,
        (held, from): (Permissions, &[PermissionOverwrite]),
        (bit, to): (Permissions, &[PermissionOverwrite]),
    ) -> bool {
        if to.iter().any(|rule| self.who(rule).is_none()) {
            return false;
        }
        let allows = |bit, rules| self.named(rules, |rule| rule.allow.contains(bit));
        let denies = |bit, rules| self.named(rules, |rule| rule.deny.contains(bit));
        let everyone = (Who::Everyone, self.id.get());
        let (allowed, denied) = (allows(bit, to), denies(bit, to));
        let (from_allowed, from_denied) = (allows(held, from), denies(held, from));
        if held == bit && from_allowed == allowed && from_denied == denied {
            return true;
        }
        // Someone may be denied it there who has it here.
        if denied.iter().any(|(who, _)| *who != Who::Everyone) {
            return false;
        }
        let base_counts = allowed.contains(&everyone) || !denied.contains(&everyone);
        if allowed.contains(&everyone) || base_counts && self.everyone().contains(bit) {
            return true;
        }
        // Each way to have the one here has to be a way to have the other there. Their roles alone
        // are such a way only if it is the same permission.
        let base_counts_here = !from_denied.contains(&everyone);
        let role_has =
            |id: u64| self.roles.get(&RoleId::new(id)).is_some_and(|role| role.contains(bit));
        !from_allowed.contains(&everyone)
            && (held == bit && base_counts || !base_counts_here)
            && from_allowed.iter().all(|way| {
                allowed.contains(way) || way.0 == Who::Role && base_counts && role_has(way.1)
            })
    }

    /// Whom the rules that fit are for.
    fn named(
        &self,
        rules: &[PermissionOverwrite],
        fits: impl Fn(&PermissionOverwrite) -> bool,
    ) -> BTreeSet<(Who, u64)> {
        let found = rules.iter().filter(|rule| fits(rule));
        found.filter_map(|rule| Some((self.who(rule)?, rule.id.get()))).collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Who {
    Everyone,
    Role,
    Member,
}

/// What reading the channel's messages takes. The chat of a voice channel is only for those who can
/// join it.
fn needed(channel: &Channel) -> Permissions {
    let read = Permissions::VIEW_CHANNEL | Permissions::READ_MESSAGE_HISTORY;
    match channel.kind {
        ChannelType::GuildVoice | ChannelType::GuildStageVoice => read | Permissions::CONNECT,
        _ => read,
    }
}

/// What getting its new messages takes.
fn to_see(channel: &Channel) -> Permissions {
    needed(channel) - Permissions::READ_MESSAGE_HISTORY
}

#[cfg(test)]
mod tests;
