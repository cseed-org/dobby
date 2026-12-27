use super::*;

const OPEN: ChannelAccess =
    ChannelAccess { view_channel: true, read_message_history: true, place: Place::Channel };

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
        place: Place::PrivateThread { is_member, manage_threads },
        ..OPEN
    };
    assert!(!thread(false, false).can_read());
    assert!(thread(true, false).can_read());
    assert!(thread(false, true).can_read());
    assert!(!ChannelAccess { view_channel: false, ..thread(true, true) }.can_read());
}

#[test]
fn a_place_nobody_checked_is_closed() {
    assert!(ChannelAccess { place: Place::PublicThread, ..OPEN }.can_read());
    assert!(!ChannelAccess { place: Place::Unknown, ..OPEN }.can_read());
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

#[test]
fn narrowing_never_adds_a_channel() {
    let access =
        ChannelAccess { view_channel: true, read_message_history: true, place: Place::Channel };
    let [one, two, other] = [1, 2, 3].map(ChannelId::new);
    let visible = VisibleChannels::from_access([(one, access), (two, access)]);
    assert_eq!(visible.only(&[two, other]).iter().collect::<Vec<_>>(), [two]);
}
