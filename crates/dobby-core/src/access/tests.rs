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
