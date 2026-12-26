//! Which channels an answer may draw on: only those the asker can open and scroll back in now.

use crate::ids::ChannelId;
use std::collections::BTreeSet;

/// One person's permissions in one channel, as Discord reports them now. A thread takes the
/// permissions of its parent channel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChannelAccess {
    pub view_channel: bool,
    pub read_message_history: bool,
    /// Set for a private thread only.
    pub private_thread: Option<PrivateThreadAccess>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrivateThreadAccess {
    pub is_member: bool,
    pub manage_threads: bool,
}

impl ChannelAccess {
    pub fn can_read(self) -> bool {
        self.view_channel
            && self.read_message_history
            && self.private_thread.is_none_or(|thread| thread.is_member || thread.manage_threads)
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
mod tests {
    use super::*;

    const OPEN: ChannelAccess =
        ChannelAccess { view_channel: true, read_message_history: true, private_thread: None };

    #[test]
    fn both_permissions_are_needed() {
        assert!(OPEN.can_read());
        assert!(!ChannelAccess { view_channel: false, ..OPEN }.can_read());
        assert!(!ChannelAccess { read_message_history: false, ..OPEN }.can_read());
        assert!(!ChannelAccess::default().can_read());
    }

    #[test]
    fn a_private_thread_needs_membership_or_manage_threads() {
        let thread = |is_member, manage_threads| ChannelAccess {
            private_thread: Some(PrivateThreadAccess { is_member, manage_threads }),
            ..OPEN
        };
        assert!(!thread(false, false).can_read());
        assert!(thread(true, false).can_read());
        assert!(thread(false, true).can_read());
        assert!(!ChannelAccess { view_channel: false, ..thread(true, true) }.can_read());
    }

    #[test]
    fn only_readable_channels_are_kept() {
        let visible = VisibleChannels::from_access([
            (ChannelId::new(1), OPEN),
            (ChannelId::new(2), ChannelAccess::default()),
        ]);
        assert!(visible.contains(ChannelId::new(1)));
        assert_eq!(visible.iter().count(), 1);
    }
}
