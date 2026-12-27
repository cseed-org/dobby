use super::*;
use proptest::prelude::*;
use serde_json::{Value, json};

const SERVER: u64 = 9;
const OWNER: u64 = 8;
/// Someone with no role, unless the test says so.
const PERSON: u64 = 1;
const VIEW: Permissions = Permissions::VIEW_CHANNEL;
const READ: Permissions = VIEW.union(Permissions::READ_MESSAGE_HISTORY);
const NONE: Permissions = Permissions::empty();

fn guild(roles: &[(u64, Permissions)]) -> Guild {
    let roles: Vec<Value> = roles
        .iter()
        .map(|(id, permissions)| {
            json!({
                "id": id.to_string(), "name": "synthetic", "permissions": permissions.bits().to_string(),
                "color": 0, "colors": {"primary_color": 0}, "hoist": false, "managed": false,
                "mentionable": false, "position": 1, "flags": 0,
            })
        })
        .collect();
    serde_json::from_value(json!({
        "id": SERVER.to_string(), "owner_id": OWNER.to_string(), "name": "synthetic", "roles": roles,
        "afk_timeout": 300, "default_message_notifications": 0, "emojis": [], "stickers": [],
        "explicit_content_filter": 0, "features": [], "mfa_level": 0, "nsfw_level": 0,
        "preferred_locale": "en-US", "premium_progress_bar_enabled": false, "premium_tier": 0,
        "system_channel_flags": 0, "verification_level": 0,
    }))
    .unwrap()
}

/// `(is a member's, ID, allow, deny)`
type Rule = (bool, u64, Permissions, Permissions);

fn channel(id: u64, kind: ChannelType, rules: &[Rule]) -> Channel {
    let rules: Vec<Value> = rules
        .iter()
        .map(|(is_member, id, allow, deny)| {
            json!({
                "id": id.to_string(), "type": u8::from(*is_member),
                "allow": allow.bits().to_string(), "deny": deny.bits().to_string(),
            })
        })
        .collect();
    let kind = u8::from(kind);
    serde_json::from_value(
        json!({"id": id.to_string(), "type": kind, "permission_overwrites": rules}),
    )
    .unwrap()
}

fn person(user: u64, roles: &[u64]) -> Person {
    let roles = roles.iter().copied().map(RoleId::new).collect();
    Person { user: UserId::new(user), roles, is_silenced: false }
}

/// Whether someone with these roles can read a channel with these rules.
fn reads(everyone: Permissions, rules: &[Rule], user: u64, roles: &[u64]) -> bool {
    let manager = Permissions::ADMINISTRATOR;
    let guild = guild(&[(SERVER, everyone), (20, NONE), (21, READ), (22, manager)]);
    let server = Server::new(&guild, vec![channel(7, ChannelType::GuildText, rules)]);
    server.access(&person(user, roles), ChannelId::new(7), Place::Channel).can_read()
}

#[test]
fn overwrites_count_in_discords_order() {
    let closed = (false, SERVER, NONE, READ);
    assert!(reads(READ, &[], PERSON, &[]));
    assert!(!reads(NONE, &[], PERSON, &[]) && reads(NONE, &[], PERSON, &[21]));
    assert!(!reads(VIEW, &[], PERSON, &[]), "seeing a channel is not reading it");
    assert!(!reads(READ, &[closed], PERSON, &[21]));
    // A role that lets in wins over one that keeps out, and the person's own rule over both.
    let (lets, keeps) = ((false, 20, READ, NONE), (false, 21, NONE, READ));
    assert!(reads(READ, &[closed, lets, keeps], PERSON, &[20, 21]));
    assert!(!reads(READ, &[closed, lets, keeps], PERSON, &[21]));
    assert!(!reads(READ, &[lets, (true, PERSON, NONE, VIEW)], PERSON, &[20]));
    assert!(reads(READ, &[closed, (true, PERSON, READ, NONE)], PERSON, &[]));
    assert!(!reads(READ, &[closed, (true, 2, READ, NONE)], PERSON, &[]), "someone else's rule");
    // Nothing keeps out the owner and administrators.
    assert!(reads(NONE, &[closed], OWNER, &[]) && reads(NONE, &[closed], PERSON, &[22]));
}

#[test]
fn what_discord_does_not_tell_is_a_no() {
    let guild = guild(&[(SERVER, READ)]);
    let mut without_rules = channel(6, ChannelType::GuildText, &[]);
    without_rules.permission_overwrites = None;
    let mut unknown_rule = channel(5, ChannelType::GuildText, &[(true, 2, NONE, NONE)]);
    unknown_rule.permission_overwrites.as_mut().unwrap()[0].kind =
        PermissionOverwriteType::Unknown(9);
    let open = channel(7, ChannelType::GuildText, &[]);
    let server = Server::new(&guild, vec![open, without_rules, unknown_rule]);
    let reads =
        |id, place| server.access(&person(PERSON, &[]), ChannelId::new(id), place).can_read();
    assert!(reads(7, Place::Channel) && !reads(7, Place::Unknown));
    for id in [4, 5, 6] {
        assert!(!reads(id, Place::Channel), "{id}");
        let (open, other) = (ChannelId::new(7), ChannelId::new(id));
        assert!(!server.all_viewers_can_read(open, other), "{id}");
        assert!(!server.all_viewers_can_read(other, open) || id == 5, "{id}");
    }
}

#[test]
fn a_private_thread_is_for_its_members_and_managers() {
    let manage = READ | Permissions::MANAGE_THREADS;
    let guild = guild(&[(SERVER, READ), (20, manage)]);
    let server = Server::new(&guild, vec![channel(7, ChannelType::GuildText, &[])]);
    let reads = |roles: &[u64], is_member| {
        let place = Place::PrivateThread { is_member, manage_threads: true };
        server.access(&person(PERSON, roles), ChannelId::new(7), place).can_read()
    };
    assert!(!reads(&[], false), "only Discord says who manages threads");
    assert!(reads(&[], true) && reads(&[20], false));
}

#[test]
fn a_voice_channels_chat_is_for_those_who_can_join() {
    let guild = guild(&[(SERVER, READ), (20, Permissions::CONNECT)]);
    let voice = channel(7, ChannelType::GuildVoice, &[]);
    let more = [(6, ChannelType::GuildText), (5, ChannelType::GuildVoice)];
    let mut channels = vec![voice];
    channels.extend(more.map(|(id, kind)| channel(id, kind, &[])));
    let server = Server::new(&guild, channels);
    let reads = |roles: &[u64]| {
        server.access(&person(PERSON, roles), ChannelId::new(7), Place::Channel).can_read()
    };
    assert!(!reads(&[]) && reads(&[20]));
    let (voice, text) = (ChannelId::new(7), ChannelId::new(6));
    assert!(server.all_viewers_can_read(voice, text) && !server.all_viewers_can_read(text, voice));
    let other_voice = ChannelId::new(5);
    assert!(server.all_viewers_can_read(voice, voice));
    assert!(!server.all_viewers_can_read(voice, other_voice));
}

#[test]
fn someone_in_time_out_gets_no_voice_chat_from_a_digest() {
    let guild = guild(&[(SERVER, READ | Permissions::CONNECT)]);
    let (text, voice) = (ChannelId::new(6), ChannelId::new(7));
    let channels =
        vec![channel(6, ChannelType::GuildText, &[]), channel(7, ChannelType::GuildVoice, &[])];
    let server = Server::new(&guild, channels);
    let silenced = Person { is_silenced: true, ..person(PERSON, &[]) };
    let access = |id| server.access(&silenced, id, Place::Channel);
    assert!(access(text).view_channel && !access(voice).can_read());
    // Everyone may join it by the rules, but this person can't now.
    assert!(!server.all_viewers_can_read(text, voice));
}

#[test]
fn the_usual_channels_are_compared_well() {
    let guild = guild(&[(SERVER, READ), (20, NONE), (21, READ)]);
    let closed = (false, SERVER, NONE, VIEW);
    let officers = (false, 20, VIEW, NONE);
    let more = (false, 21, VIEW, NONE);
    let text = |id, rules: &[Rule]| channel(id, ChannelType::GuildText, rules);
    let channels = vec![
        text(1, &[]),
        text(2, &[closed, officers]),
        text(3, &[closed, officers]),
        text(4, &[closed, officers, more]),
    ];
    let server = Server::new(&guild, channels);
    let shared = |from, to| server.all_viewers_can_read(ChannelId::new(from), ChannelId::new(to));
    assert!(shared(2, 1) && shared(2, 3) && shared(2, 4) && shared(1, 1));
    assert!(!shared(1, 2) && !shared(4, 2));
}

#[test]
fn who_sees_a_channel_may_not_read_its_history() {
    let history = Permissions::READ_MESSAGE_HISTORY;
    // Only members (role 20) read what was written before.
    let guild = guild(&[(SERVER, VIEW), (20, history)]);
    let text = |id, rules: &[Rule]| channel(id, ChannelType::GuildText, rules);
    let officers = [(false, SERVER, NONE, READ), (false, 21, READ, NONE)];
    let server = Server::new(&guild, vec![text(1, &[]), text(2, &[]), text(3, &officers)]);
    let shared = |from, to| server.all_viewers_can_read(ChannelId::new(from), ChannelId::new(to));
    assert!(!shared(1, 2) && !shared(1, 1) && !shared(3, 1));
    assert!(shared(3, 3), "whoever the rule lets in reads the history too");
}

#[test]
fn whoever_could_see_a_channel_is_named_or_it_is_open_to_anyone() {
    let admin = Permissions::ADMINISTRATOR;
    let mut open = guild(&[(SERVER, READ), (20, NONE), (21, VIEW), (22, admin), (23, admin)]);
    let mut closed = guild(&[(SERVER, NONE), (20, NONE), (21, VIEW)]);
    // Role 23 is a bot's own.
    open.roles[4].tags = serde_json::from_value(json!({"bot_id": "77"})).unwrap();
    let (shut, officers) = ((false, SERVER, NONE, VIEW), (false, 20, VIEW, NONE));
    let viewers = |guild: &Guild, rules: &[Rule]| {
        let server = Server::new(guild, vec![channel(7, ChannelType::GuildText, rules)]);
        let viewers = server.viewers(ChannelId::new(7))?;
        let roles: Vec<_> = viewers.roles.into_iter().map(RoleId::get).collect();
        let people: Vec<_> = viewers.people.into_iter().map(UserId::get).collect();
        Some((roles, people))
    };
    assert_eq!(viewers(&open, &[]), None);
    assert_eq!(viewers(&open, &[shut, officers]), Some((vec![20, 22], vec![OWNER])));
    let one = (true, PERSON, VIEW, NONE);
    assert_eq!(viewers(&open, &[shut, one]), Some((vec![22], vec![PERSON, OWNER])));
    assert_eq!(viewers(&open, &[(false, SERVER, VIEW, NONE)]), None);
    // Without a rule for everyone, a role's own permission is enough.
    assert_eq!(viewers(&closed, &[officers]), Some((vec![20, 21], vec![OWNER])));
    assert_eq!(Server::new(&open, vec![]).viewers(ChannelId::new(7)), None);
    closed.roles[0].permissions = admin;
    assert_eq!(viewers(&closed, &[shut]), None);
}

#[test]
fn writing_takes_every_permission_and_a_channel_that_holds_messages() {
    let every = READ | Permissions::SEND_MESSAGES | Permissions::ATTACH_FILES;
    let can = |held: Permissions, kind, rules: &[Rule]| {
        let server = Server::new(&guild(&[(SERVER, held)]), vec![channel(7, kind, rules)]);
        server.can_write(&person(PERSON, &[]), ChannelId::new(7))
    };
    assert!(can(every, ChannelType::GuildText, &[]));
    for missing in [
        VIEW,
        Permissions::READ_MESSAGE_HISTORY,
        Permissions::SEND_MESSAGES,
        Permissions::ATTACH_FILES,
    ] {
        assert!(!can(every - missing, ChannelType::GuildText, &[]), "{missing:?}");
        assert!(!can(every, ChannelType::GuildText, &[(true, PERSON, NONE, missing)]));
    }
    assert!(!can(every, ChannelType::GuildCategory, &[]));
    let server = Server::new(&guild(&[(SERVER, every)]), vec![]);
    assert!(!server.can_write(&person(PERSON, &[]), ChannelId::new(7)), "no such channel");
}

#[test]
fn a_time_out_leaves_only_seeing_and_reading() {
    let all = READ | Permissions::MANAGE_THREADS | Permissions::CONNECT;
    let guild = guild(&[(SERVER, all), (22, Permissions::ADMINISTRATOR)]);
    let channels =
        vec![channel(7, ChannelType::GuildText, &[]), channel(6, ChannelType::GuildVoice, &[])];
    let server = Server::new(&guild, channels);
    let thread = Place::PrivateThread { is_member: false, manage_threads: false };
    let reads = |user, roles: &[u64], is_silenced| {
        let person = Person { is_silenced, ..person(user, roles) };
        [(7, Place::Channel), (7, thread), (6, Place::Channel)]
            .map(|(id, place)| server.access(&person, ChannelId::new(id), place).can_read())
    };
    assert_eq!(reads(PERSON, &[], false), [true; 3]);
    assert_eq!(reads(PERSON, &[], true), [true, false, false]);
    assert_eq!((reads(OWNER, &[], true), reads(PERSON, &[22], true)), ([true; 3], [true; 3]));
}

fn permissions() -> impl Strategy<Value = Permissions> {
    (any::<bool>(), any::<bool>()).prop_map(|(view, history)| {
        let bit = |is_set, bit| if is_set { bit } else { NONE };
        bit(view, VIEW) | bit(history, Permissions::READ_MESSAGE_HISTORY)
    })
}

/// Rules for everyone, for two roles and for one person.
fn rules() -> impl Strategy<Value = Vec<Rule>> {
    let ids = [(false, SERVER), (false, 20), (false, 21), (true, PERSON)];
    proptest::sample::subsequence(ids.to_vec(), 0..=4).prop_flat_map(|ids| {
        ids.into_iter()
            .map(|(is_member, id)| {
                (permissions(), permissions())
                    .prop_map(move |(allow, deny)| (is_member, id, allow, deny - allow))
            })
            .collect::<Vec<_>>()
    })
}

proptest! {
    /// Whatever the rules: nobody sees the audience's channel who can't read the shared one.
    #[test]
    fn sharing_never_shows_someone_what_they_cannot_read(
        base in (permissions(), permissions(), permissions()),
        from in rules(),
        to in rules(),
    ) {
        let guild = guild(&[(SERVER, base.0), (20, base.1), (21, base.2)]);
        let text = |id, rules: &[Rule]| channel(id, ChannelType::GuildText, rules);
        let server = Server::new(&guild, vec![text(1, &from), text(2, &to)]);
        let (from, to) = (ChannelId::new(1), ChannelId::new(2));
        if let Some(viewers) = server.viewers(from) {
            for user in [PERSON, 2, OWNER] {
                for roles in [&[][..], &[20], &[21], &[20, 21]] {
                    let person = person(user, roles);
                    let is_named = viewers.people.contains(&person.user)
                        || !viewers.roles.is_disjoint(&person.roles);
                    let sees = server.access(&person, from, Place::Channel).view_channel;
                    prop_assert!(!sees || is_named, "{} {:?} is missing", user, roles);
                }
            }
        }
        if server.all_viewers_can_read(from, to) {
            for user in [PERSON, 2, OWNER] {
                for roles in [&[][..], &[20], &[21], &[20, 21]] {
                    let person = person(user, roles);
                    let access = |channel| server.access(&person, channel, Place::Channel);
                    let is_safe = !access(from).view_channel || access(to).can_read();
                    prop_assert!(is_safe, "{} {:?}", user, roles);
                }
            }
        }
    }
}
