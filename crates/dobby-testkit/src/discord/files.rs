//! Files: the form that a client uploads them with, which ones a message has, and their addresses.

use super::world::{File, Refusal, World, refuse};
use jiff::SignedDuration;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Discord's limits: for a whole request, for each file, and how many files a message has.
const MAX_REQUEST: usize = 25 << 20;
const MAX_FILE: usize = 20 << 20;
const MAX_FILES: usize = 10;
const TOO_MANY: Refusal =
    refuse(400, 30015, "Maximum number of attachments in a message reached (10)");
const TOO_LARGE: Refusal = refuse(413, 40005, "Request entity too large");
const INVALID: Refusal = refuse(400, 50035, "Invalid Form Body");

/// How long an address works. Discord documents only that it ends; this is what it does.
const ADDRESS_TIME: SignedDuration = SignedDuration::from_hours(24);

pub struct Upload {
    /// The `n` in `files[n]`.
    number: u64,
    name: String,
    bytes: Vec<u8>,
}

/// The JSON of a request and the files it uploads. `None` if the body is neither JSON nor a whole
/// form with its JSON in `payload_json`.
pub fn read(content_type: &str, body: &[u8]) -> Option<(Value, Vec<Upload>)> {
    let Some(boundary) = content_type.strip_prefix("multipart/form-data; boundary=") else {
        let json = if body.is_empty() { Value::Null } else { serde_json::from_slice(body).ok()? };
        return Some((json, Vec::new()));
    };
    let delimiter = format!("\r\n--{}", boundary.trim_matches('"'));
    // The first delimiter may be at the very beginning.
    let body = [b"\r\n", body].concat();
    let (_, mut rest) = cut(&body, delimiter.as_bytes())?;
    let (mut json, mut uploads) = (Value::Null, Vec::new());
    while !rest.starts_with(b"--") {
        let (part, after) = cut(rest, delimiter.as_bytes())?;
        rest = after;
        let (head, bytes) = cut(part, b"\r\n\r\n")?;
        let head = std::str::from_utf8(head).ok()?;
        let field = |name: &str| Some(head.split_once(name)?.1.split_once('"')?.0);
        let name = field("; name=\"")?;
        if name == "payload_json" {
            json = serde_json::from_slice(bytes).ok()?;
        } else {
            let number = name.strip_prefix("files[")?.strip_suffix(']')?.parse().ok()?;
            let name = field("; filename=\"")?.to_owned();
            uploads.push(Upload { number, name, bytes: bytes.to_vec() });
        }
    }
    Some((json, uploads))
}

/// What is before the mark and what is after it.
fn cut<'a>(bytes: &'a [u8], mark: &[u8]) -> Option<(&'a [u8], &'a [u8])> {
    let at = bytes.windows(mark.len()).position(|window| window == mark)?;
    Some((&bytes[..at], &bytes[at + mark.len()..]))
}

/// Keeps the files that came with a request. Afterwards `attachments` names them by their real IDs,
/// and `files` holds the IDs of all of them, for [`of_message`].
pub fn keep(
    world: &mut World,
    size: usize,
    body: &mut Value,
    uploads: Vec<Upload>,
) -> Result<(), Refusal> {
    if size > MAX_REQUEST || uploads.iter().any(|upload| upload.bytes.len() > MAX_FILE) {
        return Err(TOO_LARGE);
    }
    // An answer to a command or a press has its message in `data`.
    let message = if body["data"].is_object() { &mut body["data"] } else { body };
    let Some(message) = message.as_object_mut() else {
        return if uploads.is_empty() { Ok(()) } else { Err(INVALID) };
    };
    message.remove("files");
    let mut ids = BTreeMap::new();
    for Upload { number, name, bytes } in uploads {
        let id = world.new_id();
        if name.is_empty() || ids.insert(number, id).is_some() {
            return Err(INVALID);
        }
        let content_type = content_type(&name).to_owned();
        world.files.insert(id, File { id, name, content_type, bytes });
    }
    for listed in message.get_mut("attachments").and_then(Value::as_array_mut).into_iter().flatten()
    {
        if let Some(id) = id_of(listed).and_then(|number| ids.get(&number)) {
            listed["id"] = id.to_string().into();
        }
    }
    if !ids.is_empty() {
        message.insert("files".into(), json!(ids.values().collect::<Vec<_>>()));
    }
    Ok(())
}

fn id_of(attachment: &Value) -> Option<u64> {
    let id = &attachment["id"];
    id.as_u64().or_else(|| id.as_str()?.parse().ok())
}

/// The files that a message has after a request that [`keep`] prepared: those that `attachments`
/// lists, or without it all it had, and the new ones.
pub fn of_message(body: &Value, had: &[u64]) -> Result<Vec<u64>, Refusal> {
    let new = body["files"].as_array().into_iter().flatten().filter_map(Value::as_u64);
    let new: Vec<_> = new.collect();
    let mut files = Vec::new();
    match body["attachments"].as_array() {
        None => files.extend(had),
        Some(listed) => {
            for attachment in listed {
                let id = id_of(attachment).filter(|id| had.contains(id) || new.contains(id));
                files.push(id.ok_or(INVALID)?);
            }
        }
    }
    let missing: Vec<_> = new.into_iter().filter(|id| !files.contains(id)).collect();
    files.extend(missing);
    if files.len() > MAX_FILES * 2 { Err(TOO_MANY) } else { Ok(files) }
}

fn content_type(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or_default().to_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// A new address each time, which ends some time later.
pub fn address(world: &World, file: &File) -> String {
    let ends = (world.now + ADDRESS_TIME).as_second();
    let File { id, name, .. } = file;
    let signature = signature(*id, ends);
    format!("{}/attachments/{id}/{name}?ex={ends:x}&hm={signature}", world.address)
}

fn signature(id: u64, ends: i64) -> String {
    format!("{id:x}{ends:x}")
}

/// What is at an address, unless it has ended or was changed.
pub fn download(world: &World, path: &str, query: &str) -> Option<Vec<u8>> {
    let id = path.split('/').next()?.parse().ok()?;
    let (ends, signed) = query.strip_prefix("ex=")?.split_once("&hm=")?;
    let ends = i64::from_str_radix(ends, 16).ok()?;
    let is_valid = signed == signature(id, ends) && world.now.as_second() < ends;
    is_valid.then(|| world.files.get(&id).map(|file| file.bytes.clone()))?
}
