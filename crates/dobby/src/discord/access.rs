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
    channels: BTreeMap<ChannelId, Channel>,
}

/// Someone in the server.
pub struct Person {
    pub user: UserId,
    pub roles: BTreeSet<RoleId>,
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
            view_channel: held.contains(needed(channel) - Permissions::READ_MESSAGE_HISTORY),
            read_message_history: held.contains(Permissions::READ_MESSAGE_HISTORY),
            place,
        }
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
        held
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

    /// Whether everyone who can read `audience` can certainly read `other` too. It compares the rules
    /// of the two channels instead of asking for every person, which would need a list of all the
    /// members. When the rules differ in a way that it can't follow, the answer is no.
    pub fn all_readers_can_read(&self, audience: ChannelId, other: ChannelId) -> bool {
        let find = |id| {
            let channel = self.channels.get(&id)?;
            Some((channel, channel.permission_overwrites.as_deref()?))
        };
        let (Some((from, from_rules)), Some((to, to_rules))) = (find(audience), find(other)) else {
            return false;
        };
        if audience == other {
            return true;
        }
        needed(to).iter().all(|bit| {
            let known = needed(from).contains(bit);
            self.implies(bit, known.then_some(from_rules), to_rules)
        })
    }

    /// Whether everyone who has `bit` by the rules `from` has it by the rules `to`. `None` means that
    /// nothing is known about them.
    fn implies(
        &self,
        bit: Permissions,
        from: Option<&[PermissionOverwrite]>,
        to: &[PermissionOverwrite],
    ) -> bool {
        if to.iter().any(|rule| self.who(rule).is_none()) {
            return false;
        }
        let rules = |overwrites: &[PermissionOverwrite], allow: bool| -> BTreeSet<(Who, u64)> {
            let has = |rule: &&PermissionOverwrite| {
                (if allow { rule.allow } else { rule.deny }).contains(bit)
            };
            let found = overwrites.iter().filter(has);
            found.filter_map(|rule| Some((self.who(rule)?, rule.id.get()))).collect()
        };
        let everyone = (Who::Everyone, self.id.get());
        let (allowed, denied) = (rules(to, true), rules(to, false));
        if let Some(from) = from
            && rules(from, true) == allowed
            && rules(from, false) == denied
        {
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
        let Some(from) = from else { return false };
        // Each way to have it here has to be a way to have it there.
        let (from_allowed, from_denied) = (rules(from, true), rules(from, false));
        let base_counts_here = !from_denied.contains(&everyone);
        let role_has =
            |id: u64| self.roles.get(&RoleId::new(id)).is_some_and(|role| role.contains(bit));
        !from_allowed.contains(&everyone)
            && (base_counts || !base_counts_here)
            && from_allowed.iter().all(|way| {
                allowed.contains(way) || way.0 == Who::Role && base_counts && role_has(way.1)
            })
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

#[cfg(test)]
mod tests;
