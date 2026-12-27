//! Whom people mean by the guests they name. Nobody is invited by a guess: Dobby asks, with the names.

use super::{PREPARING, refuse};
use crate::features::tasks::{
    NameMatch, match_name,
    text::{one_line, plain},
};
use dobby_core::{
    Error, ErrorKind, Result, Sensitive,
    ids::UserId,
    ports::dashboard::{Invitee, Officer},
};

/// The dashboard's limit.
const MAX_GUESTS: usize = 200;
/// Of those who fit one name.
const MAX_NAMED: usize = 10;

/// Everyone who fits, each with the name for the card.
type Found = Vec<(Invitee, String)>;

/// The guests, and their names for the card.
pub(super) fn find(wanted: &[String], officers: &[Officer]) -> Result<(Vec<Invitee>, Vec<String>)> {
    let officers: Vec<_> = officers.iter().filter(|officer| officer.active).collect();
    let (mut invitees, mut names, mut questions) = (vec![], vec![], vec![]);
    for guest in wanted {
        let guest = guest.trim();
        let mut found = match mentioned(guest) {
            Some(person) => by_id(person, &officers),
            None => by_name(guest, &officers),
        };
        if found.len() != 1 {
            questions.push(question(guest, &found));
        } else if let Some((invitee, name)) = found.pop()
            && !invitees.contains(&invitee)
        {
            invitees.push(invitee);
            names.push(name);
        }
    }
    if !questions.is_empty() {
        questions
            .push("Say the full name, or @mention them. Nothing is on the calendar yet.".into());
        return Err(Error::new(ErrorKind::InvalidInput, PREPARING)
            .told("Dobby isn't sure who one of the guests is. Use the full name, or @mention them.")
            .asking(questions.join("\n")));
    }
    if invitees.len() > MAX_GUESTS {
        return Err(refuse("That is too many guests. Invite a team instead."));
    }
    Ok((invitees, names))
}

/// Whom `<@123>` means. The model may leave out what is around the number.
fn mentioned(guest: &str) -> Option<UserId> {
    guest.trim_start_matches(['<', '@', '!']).trim_end_matches('>').parse().ok()
}

fn named(officer: &Officer) -> (Invitee, String) {
    (Invitee::User(officer.id.clone()), officer.name.expose().to_owned())
}

fn by_id(person: UserId, officers: &[&Officer]) -> Found {
    let is_it = |officer: &&&Officer| officer.discord_id == Some(person);
    officers.iter().filter(is_it).map(|officer| named(officer)).collect()
}

/// Officers by first or full name, and teams by their whole name.
fn by_name(guest: &str, officers: &[&Officer]) -> Found {
    let people: Vec<(_, Sensitive)> =
        officers.iter().map(|officer| (named(officer), officer.name.clone())).collect();
    let mut found = match match_name(guest, &people) {
        NameMatch::One(person) => vec![person],
        NameMatch::Several(people) => people,
        NameMatch::None => vec![],
    };
    for team in officers.iter().flat_map(|officer| &officer.teams) {
        let name = team.name.expose();
        let invitee = Invitee::Subteam(team.id.clone());
        if name.to_lowercase() == guest.to_lowercase()
            && found.iter().all(|(known, _)| *known != invitee)
        {
            found.push((invitee, format!("{name} (team)")));
        }
    }
    found
}

fn question(guest: &str, found: &[(Invitee, String)]) -> String {
    if found.is_empty() && mentioned(guest).is_some() {
        return "Someone you mentioned has no active account on the dashboard.".into();
    }
    let guest = plain(&one_line(guest, 80));
    if found.is_empty() {
        return format!("Dobby found no officer or team called “{guest}” on the dashboard.");
    }
    let mut names: Vec<_> =
        found.iter().take(MAX_NAMED).map(|(_, name)| plain(&one_line(name, 80))).collect();
    if found.len() > MAX_NAMED {
        names.push(format!("{} more", found.len() - MAX_NAMED));
    }
    let last = names.pop().unwrap_or_default();
    format!("Which “{guest}” do you mean: {} or {last}?", names.join(", "))
}
