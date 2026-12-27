//! What a person may do, from the Discord roles they hold right now.

use crate::ids::RoleId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// From least to most. The top three are the officer dashboard's roles.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum AccessLevel {
    /// Holds none of the roles Dobby knows.
    #[default]
    Guest,
    Member,
    Officer,
    Director,
    Leadership,
}

/// Which Discord roles give which level. Empty by default, so nobody has access until setup.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AccessPolicy {
    pub member: BTreeSet<RoleId>,
    pub officer: BTreeSet<RoleId>,
    pub director: BTreeSet<RoleId>,
    pub leadership: BTreeSet<RoleId>,
}

impl AccessPolicy {
    /// The highest level any of the roles gives.
    pub fn level(&self, roles: &BTreeSet<RoleId>) -> AccessLevel {
        [
            (&self.leadership, AccessLevel::Leadership),
            (&self.director, AccessLevel::Director),
            (&self.officer, AccessLevel::Officer),
            (&self.member, AccessLevel::Member),
        ]
        .into_iter()
        .find(|(granting, _)| !granting.is_disjoint(roles))
        .map_or(AccessLevel::Guest, |(_, level)| level)
    }

    /// The roles that give at least officer access.
    pub fn officers(&self) -> BTreeSet<RoleId> {
        [&self.officer, &self.director, &self.leadership].into_iter().flatten().copied().collect()
    }
}

#[cfg(test)]
mod tests;
