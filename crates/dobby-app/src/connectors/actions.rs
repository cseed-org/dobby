//! Every action Dobby may run at a connected service, by name and version. The client refuses
//! whatever is not here, so neither a model nor a new version at Composio can widen what Dobby does.
//! Names, versions and arguments were checked on 2026-12-27 at `docs.composio.dev/toolkits` and
//! `docs.luma.com`; check them again when changing a version.

use dobby_core::ports::connectors::Service;

pub mod notion {
    pub const SEARCH: &str = "NOTION_SEARCH_NOTION_PAGE";
    /// A page's title and state, also of one that is in no database.
    pub const PAGE: &str = "NOTION_FETCH_ROW";
    pub const READ_PAGE: &str = "NOTION_GET_PAGE_MARKDOWN";
    pub const CREATE_PAGE: &str = "NOTION_CREATE_NOTION_PAGE";
    pub const ADD_TO_PAGE: &str = "NOTION_APPEND_TEXT_BLOCKS";
}

pub mod drive {
    pub const FIND: &str = "GOOGLEDRIVE_FIND_FILE";
    pub const FILE: &str = "GOOGLEDRIVE_GET_FILE_METADATA";
    /// By ID only: it takes the first of several folders with the same name.
    pub const CREATE_FOLDER: &str = "GOOGLEDRIVE_CREATE_FOLDER";
    pub const MOVE: &str = "GOOGLEDRIVE_MOVE_FILE";
    pub const TRASH: &str = "GOOGLEDRIVE_TRASH_FILE";
    pub const WHO_OPENS: &str = "GOOGLEDRIVE_LIST_PERMISSIONS";
    pub const SHARE: &str = "GOOGLEDRIVE_CREATE_PERMISSION";
}

pub mod docs {
    pub const READ: &str = "GOOGLEDOCS_GET_DOCUMENT_PLAINTEXT";
    pub const CREATE: &str = "GOOGLEDOCS_CREATE_DOCUMENT";
    pub const ADD_TEXT: &str = "GOOGLEDOCS_INSERT_TEXT_ACTION";
    pub const REPLACE: &str = "GOOGLEDOCS_REPLACE_ALL_TEXT";
}

pub mod instagram {
    pub const ACCOUNT: &str = "INSTAGRAM_GET_USER_INFO";
    pub const POSTS: &str = "INSTAGRAM_GET_IG_USER_MEDIA";
    /// Makes a draft that nobody can see and that expires after a day.
    pub const PREPARE: &str = "INSTAGRAM_POST_IG_USER_MEDIA";
    pub const PUBLISH: &str = "INSTAGRAM_POST_IG_USER_MEDIA_PUBLISH";
    pub const CONVERSATIONS: &str = "INSTAGRAM_LIST_ALL_CONVERSATIONS";
    pub const MESSAGES: &str = "INSTAGRAM_LIST_ALL_MESSAGES";
    pub const SEND: &str = "INSTAGRAM_SEND_TEXT_MESSAGE";
}

pub mod linkedin {
    pub const ACCOUNT: &str = "LINKEDIN_GET_MY_INFO";
    pub const POST: &str = "LINKEDIN_CREATE_LINKED_IN_POST";
}

/// Paths of Luma's own API.
pub mod luma {
    pub const EVENTS: &str = "/v1/calendars/events/list";
    pub const GUESTS: &str = "/v1/events/guests/list";
    pub const GUEST: &str = "/v1/events/guests/get";
    pub const DECIDE: &str = "/v1/events/guests/update-status";
    pub const INVITE: &str = "/v1/events/guests/send-invites";
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Reads,
    /// A failure may have come after the change.
    Changes,
}

const ACTIONS: &[(Service, &str, Effect)] = &[
    (Service::Notion, notion::SEARCH, Effect::Reads),
    (Service::Notion, notion::PAGE, Effect::Reads),
    (Service::Notion, notion::READ_PAGE, Effect::Reads),
    (Service::Notion, notion::CREATE_PAGE, Effect::Changes),
    (Service::Notion, notion::ADD_TO_PAGE, Effect::Changes),
    (Service::GoogleDrive, drive::FIND, Effect::Reads),
    (Service::GoogleDrive, drive::FILE, Effect::Reads),
    (Service::GoogleDrive, drive::WHO_OPENS, Effect::Reads),
    (Service::GoogleDrive, drive::CREATE_FOLDER, Effect::Changes),
    (Service::GoogleDrive, drive::MOVE, Effect::Changes),
    (Service::GoogleDrive, drive::TRASH, Effect::Changes),
    (Service::GoogleDrive, drive::SHARE, Effect::Changes),
    (Service::GoogleDocs, docs::READ, Effect::Reads),
    (Service::GoogleDocs, docs::CREATE, Effect::Changes),
    (Service::GoogleDocs, docs::ADD_TEXT, Effect::Changes),
    (Service::GoogleDocs, docs::REPLACE, Effect::Changes),
    (Service::Instagram, instagram::ACCOUNT, Effect::Reads),
    (Service::Instagram, instagram::POSTS, Effect::Reads),
    (Service::Instagram, instagram::PREPARE, Effect::Changes),
    (Service::Instagram, instagram::PUBLISH, Effect::Changes),
    (Service::Instagram, instagram::CONVERSATIONS, Effect::Reads),
    (Service::Instagram, instagram::MESSAGES, Effect::Reads),
    (Service::Instagram, instagram::SEND, Effect::Changes),
    (Service::LinkedIn, linkedin::ACCOUNT, Effect::Reads),
    (Service::LinkedIn, linkedin::POST, Effect::Changes),
    (Service::Luma, luma::EVENTS, Effect::Reads),
    (Service::Luma, luma::GUESTS, Effect::Reads),
    (Service::Luma, luma::GUEST, Effect::Reads),
    (Service::Luma, luma::DECIDE, Effect::Changes),
    (Service::Luma, luma::INVITE, Effect::Changes),
];

/// What the action does, or `None` if Dobby may not run it.
pub fn effect(service: Service, action: &str) -> Option<Effect> {
    let known = ACTIONS.iter().find(|(of, name, _)| *of == service && *name == action);
    known.map(|(_, _, effect)| *effect)
}

/// Composio's name for the service and the version of its actions. `None` for Luma, which Dobby
/// talks to directly.
pub(super) const fn toolkit(service: Service) -> Option<(&'static str, &'static str)> {
    match service {
        Service::Notion => Some(("notion", "20261211_00")),
        Service::GoogleDrive => Some(("googledrive", "20261208_00")),
        Service::GoogleDocs => Some(("googledocs", "20261214_00")),
        Service::Instagram => Some(("instagram", "20261211_00")),
        Service::LinkedIn => Some(("linkedin", "20261210_00")),
        Service::Luma => None,
    }
}
