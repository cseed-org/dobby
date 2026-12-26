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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_highest_role_wins_and_unknown_roles_give_nothing() {
        let policy = AccessPolicy {
            member: [RoleId::new(1)].into(),
            director: [RoleId::new(2)].into(),
            ..AccessPolicy::default()
        };
        let level = |ids: &[u64]| policy.level(&ids.iter().copied().map(RoleId::new).collect());
        assert_eq!(level(&[]), AccessLevel::Guest);
        assert_eq!(level(&[9]), AccessLevel::Guest);
        assert_eq!(level(&[1, 9]), AccessLevel::Member);
        assert_eq!(level(&[1, 2]), AccessLevel::Director);
        assert_eq!(AccessPolicy::default().level(&[RoleId::new(1)].into()), AccessLevel::Guest);
    }
}
