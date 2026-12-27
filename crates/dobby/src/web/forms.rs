//! What a browser sent with a form or in an address.

use dobby_core::ids::{ChannelId, RoleId};
use std::collections::BTreeSet;

#[derive(Clone)]
pub struct Fields(Vec<(String, String)>);

impl Fields {
    pub fn parse(text: &[u8]) -> Self {
        Self(url::form_urlencoded::parse(text).into_owned().collect())
    }

    /// Empty when it is missing.
    pub fn get(&self, name: &str) -> &str {
        self.0.iter().find(|(known, _)| known == name).map_or("", |(_, value)| value.trim())
    }

    /// All ticked channels. `None` if one isn't an ID.
    pub fn channels(&self, name: &str) -> Option<BTreeSet<ChannelId>> {
        let ticked = self.0.iter().filter(|(known, _)| known == name);
        ticked.map(|(_, value)| value.parse().ok()).collect()
    }

    /// What was chosen for each role, from fields such as `role-50`.
    pub fn roles(&self) -> Option<Vec<(RoleId, &str)>> {
        let chosen = self.0.iter().filter_map(|(name, value)| {
            name.strip_prefix("role-").map(|role| (role, value.as_str()))
        });
        chosen.map(|(role, value)| Some((role.parse().ok()?, value))).collect()
    }
}
