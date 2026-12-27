//! Which channels an answer may draw on: only those the asker can open and scroll back in now.

use crate::ids::ChannelId;
use std::collections::BTreeSet;

/// One person's permissions in one channel, as Discord reports them now. A thread takes the
/// permissions of its parent channel. The default can read nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChannelAccess {
    pub view_channel: bool,
    pub read_message_history: bool,
    pub place: Place,
}

/// What kind of place it is. State it only when Discord said so.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Place {
    /// Not checked, or not known. Nobody can read it.
    #[default]
    Unknown,
    Channel,
    PublicThread,
    PrivateThread {
        is_member: bool,
        manage_threads: bool,
    },
}

impl ChannelAccess {
    pub fn can_read(self) -> bool {
        let place_is_open = match self.place {
            Place::Unknown => false,
            Place::Channel | Place::PublicThread => true,
            Place::PrivateThread { is_member, manage_threads } => is_member || manage_threads,
        };
        self.view_channel && self.read_message_history && place_is_open
    }
}

/// The channels one person can read at this moment. Queries over remembered messages take this
/// type, and it can only be built through the rule. Never cache one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VisibleChannels(BTreeSet<ChannelId>);

impl VisibleChannels {
    pub fn from_access(access: impl IntoIterator<Item = (ChannelId, ChannelAccess)>) -> Self {
        Self(access.into_iter().filter(|(_, access)| access.can_read()).map(|(id, _)| id).collect())
    }

    /// Without all others.
    #[must_use]
    pub fn only(mut self, channels: &[ChannelId]) -> Self {
        self.0.retain(|id| channels.contains(id));
        self
    }

    pub fn contains(&self, channel: ChannelId) -> bool {
        self.0.contains(&channel)
    }

    pub fn iter(&self) -> impl Iterator<Item = ChannelId> + '_ {
        self.0.iter().copied()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests;
