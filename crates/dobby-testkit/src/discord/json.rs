//! Discord's JSON, with every field that a strict client needs.

use super::world::{
    APPLICATION, Channel, DM, DOBBY, File, GUILD, PRIVATE_THREAD, Person, Posted, Role, World,
};
use jiff::Timestamp;
use serde_json::{Value, json};

pub fn time(at: Timestamp) -> String {
    at.strftime("%Y-%m-%dT%H:%M:%S%.6f+00:00").to_string()
}

/// Adds a field if there is a value: Discord leaves out many fields instead of sending null.
pub fn with(mut object: Value, field: &str, value: Option<impl Into<Value>>) -> Value {
    if let Some(value) = value {
        object[field] = value.into();
    }
    object
}

pub fn user(person: &Person) -> Value {
    json!({
        "id": person.id.to_string(), "username": person.name, "global_name": person.name,
        "discriminator": "0", "avatar": null, "bot": person.bot, "public_flags": 0,
    })
}

/// Without the user, as in a message.
pub fn partial_member(world: &World, person: &Person) -> Value {
    let roles: Vec<_> = person.roles.iter().map(u64::to_string).collect();
    json!({
        "roles": roles, "nick": null, "avatar": null, "joined_at": time(world.now), "deaf": false,
        "mute": false, "flags": 0, "pending": false, "communication_disabled_until": null,
        "premium_since": null,
    })
}

pub fn member(world: &World, person: &Person) -> Value {
    with(partial_member(world, person), "user", Some(user(person)))
}

pub fn role(role: &Role) -> Value {
    json!({
        "id": role.id.to_string(), "name": role.name, "permissions": role.permissions.to_string(),
        "color": 0, "colors": {"primary_color": 0, "secondary_color": null, "tertiary_color": null},
        "hoist": false, "managed": false, "mentionable": false, "flags": 0,
        "position": i32::from(role.id != GUILD),
    })
}

pub fn channel(world: &World, channel: &Channel) -> Value {
    let id = channel.id.to_string();
    if channel.kind == DM {
        let recipients: Vec<_> = channel.members.iter().map(|id| user(world.person(*id))).collect();
        return json!({"id": id, "type": DM, "recipients": recipients, "last_message_id": null});
    }
    let mut data = json!({
        "id": id, "type": channel.kind, "guild_id": GUILD.to_string(), "name": channel.name,
        "parent_id": channel.parent.map(|parent| parent.to_string()),
    });
    if channel.is_thread() {
        // Who else started one is not simulated.
        data["owner_id"] = channel.is_dobbys.then(|| DOBBY.to_string()).into();
        data["message_count"] = 0.into();
        data["member_count"] = channel.members.len().min(50).into();
        data["rate_limit_per_user"] = 0.into();
        data["thread_metadata"] = json!({
            "archived": channel.archived, "auto_archive_duration": 1440, "locked": false,
            "archive_timestamp": time(channel.made), "create_timestamp": time(channel.made),
        });
        if channel.kind == PRIVATE_THREAD {
            data["thread_metadata"]["invitable"] = false.into();
        }
    } else {
        let overwrite = |(id, overwrite): (&u64, &super::world::Overwrite)| {
            json!({
                "id": id.to_string(), "type": u8::from(overwrite.is_person),
                "allow": overwrite.allow.to_string(), "deny": overwrite.deny.to_string(),
            })
        };
        let overwrites: Vec<_> = channel.overwrites.iter().map(overwrite).collect();
        data["permission_overwrites"] = overwrites.into();
        data["position"] = 0.into();
        data["nsfw"] = false.into();
        data["topic"] = Value::Null;
    }
    data
}

pub fn thread_member(world: &World, thread: u64, person: u64) -> Value {
    json!({
        "id": thread.to_string(), "user_id": person.to_string(), "flags": 0,
        "join_timestamp": time(world.now),
    })
}

pub fn attachment(world: &World, file: &File) -> Value {
    let url = format!("{}/attachments/{}/{}", world.address, file.id, file.name);
    json!({
        "id": file.id.to_string(), "filename": file.name, "size": file.bytes.len(), "url": url,
        "proxy_url": url, "content_type": file.content_type,
    })
}

/// `as_event` adds the server and the author's membership, which REST leaves out.
pub fn message(world: &World, message: &Posted, as_event: bool) -> Value {
    let author = world.person(message.author);
    let mentioned = |id: &u64| {
        message.content.contains(&format!("<@{id}>"))
            || message.content.contains(&format!("<@!{id}>"))
    };
    let mentions: Vec<_> =
        world.people.iter().filter(|(id, _)| mentioned(id)).map(|(_, known)| user(known)).collect();
    let files = message.files.iter().map(|file| attachment(world, &world.files[file]));
    let mut data = json!({
        "id": message.id.to_string(), "channel_id": message.channel.to_string(),
        "author": user(author), "content": message.content, "timestamp": time(message.sent),
        "edited_timestamp": message.edited.map(time), "tts": false,
        "mention_everyone": message.pings.iter().any(|ping| ping == "everyone"),
        "mentions": mentions, "mention_roles": [], "attachments": files.collect::<Vec<_>>(),
        "embeds": [], "components": message.components, "pinned": false, "flags": message.flags,
        "type": if message.reply_to.is_some() { 19 } else { 0 },
    });
    if author.bot {
        data["application_id"] = APPLICATION.to_string().into();
    }
    if let Some(reply_to) = message.reply_to {
        data["message_reference"] = json!({
            "type": 0, "message_id": reply_to.to_string(),
            "channel_id": message.channel.to_string(),
        });
    }
    let guild = world.guild_of(message.channel).filter(|_| as_event);
    if guild.is_some() && author.in_server {
        data["member"] = partial_member(world, author);
    }
    with(data, "guild_id", guild)
}

pub fn guild(world: &World) -> Value {
    json!({
        "id": GUILD.to_string(), "name": "Synthetic server", "icon": null, "splash": null,
        "discovery_splash": null, "owner_id": World::owner().to_string(), "afk_channel_id": null,
        "afk_timeout": 300, "verification_level": 0, "default_message_notifications": 0,
        "explicit_content_filter": 0, "emojis": [], "features": [], "mfa_level": 0,
        "application_id": null, "system_channel_id": null, "system_channel_flags": 0,
        "rules_channel_id": null, "vanity_url_code": null, "description": null, "banner": null,
        "premium_tier": 0, "preferred_locale": "en-US", "public_updates_channel_id": null,
        "nsfw_level": 0, "stickers": [], "premium_progress_bar_enabled": false,
        "safety_alerts_channel_id": null,
        "roles": world.roles.values().map(role).collect::<Vec<_>>(),
    })
}

/// The server as the gateway sends it first.
pub fn guild_created(world: &World) -> Value {
    let list = |threads: bool| -> Vec<_> {
        let of_kind = world.channels.values().filter(|channel| {
            channel.kind != DM
                && channel.is_thread() == threads
                && !(threads && (channel.archived || world.permissions(DOBBY, channel.id) == 0))
        });
        of_kind.map(|known| channel(world, known)).collect()
    };
    let mut data = guild(world);
    data["joined_at"] = time(world.now).into();
    data["large"] = false.into();
    data["unavailable"] = false.into();
    data["member_count"] = world.people.values().filter(|person| person.in_server).count().into();
    data["voice_states"] = json!([]);
    data["presences"] = json!([]);
    data["stage_instances"] = json!([]);
    data["guild_scheduled_events"] = json!([]);
    data["members"] = json!([member(world, world.person(DOBBY))]);
    data["channels"] = list(false).into();
    data["threads"] = list(true).into();
    data
}
