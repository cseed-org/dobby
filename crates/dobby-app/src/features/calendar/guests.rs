//! Whom people mean by the guests they name, and who gets an email. Nobody is invited by a guess: Dobby
//! asks, with the names.

use super::{PREPARING, refuse};
use crate::features::tasks::{
    NameMatch, match_name,
    text::{one_line, plain},
};
use dobby_core::{
    Error, ErrorKind, Result, Sensitive,
    ids::UserId,
    ports::dashboard::{Guests, Invitee, Meeting, Officer, Ref},
};
use std::fmt::Write as _;

/// The dashboard's limit.
const MAX_GUESTS: usize = 200;
/// Of those who fit one name.
const MAX_NAMED: usize = 10;

/// Everyone who fits, each with the name for the card.
type Found = Vec<(Invitee, String)>;

const UNCHANGED: &str = "Nothing is changed yet.";
const UNKNOWN: &str = "This emails all guests. Dobby can't tell how many they are, or how many of \
                       them are outside the club.";

/// The guests, and their names for the card.
pub(super) fn find(wanted: &[String], officers: &[Officer]) -> Result<(Vec<Invitee>, Vec<String>)> {
    let officers = active(officers);
    let found =
        choose(wanted, |guest| search(guest, &officers), "Nothing is on the calendar yet.")?;
    Ok(found.into_iter().unzip())
}

fn active(officers: &[Officer]) -> Vec<&Officer> {
    officers.iter().filter(|officer| officer.active).collect()
}

fn search(guest: &str, officers: &[&Officer]) -> Found {
    match mentioned(guest) {
        Some(person) => by_id(person, officers),
        None => by_name(guest, officers),
    }
}

/// The one guest that each name means. `so_far` ends the question if one of them is not clear.
fn choose(wanted: &[String], search: impl Fn(&str) -> Found, so_far: &str) -> Result<Found> {
    let (mut chosen, mut questions) = (Found::new(), vec![]);
    for guest in wanted {
        let guest = guest.trim();
        let mut found = search(guest);
        if found.len() != 1 {
            questions.push(question(guest, &found));
        } else if let Some(one) = found.pop()
            && !chosen.contains(&one)
        {
            chosen.push(one);
        }
    }
    if !questions.is_empty() {
        questions.push(format!("Say the full name, or @mention them. {so_far}"));
        return Err(Error::new(ErrorKind::InvalidInput, PREPARING)
            .told("Dobby isn't sure who one of the guests is. Use the full name, or @mention them.")
            .asking(questions.join("\n")));
    }
    if chosen.len() > MAX_GUESTS {
        return Err(refuse("That is too many guests. Invite a team instead."));
    }
    Ok(chosen)
}

/// Who comes and who goes, each with the name for the card.
pub(super) struct Changed {
    added: Found,
    removed: Found,
}

impl Changed {
    /// For the card, each line after a line break.
    pub(super) fn lines(&self) -> String {
        let mut lines = String::new();
        for (what, who) in [("New guests", &self.added), ("Taken off", &self.removed)] {
            if !who.is_empty() {
                let names: Vec<_> = who.iter().map(|(_, name)| name.as_str()).collect();
                let _ = write!(lines, "\n{what}: {}", names.join(", "));
            }
        }
        lines
    }

    /// Who is added, and who is taken off.
    pub(super) fn invitees(self) -> (Vec<Invitee>, Vec<Invitee>) {
        let only = |all: Found| all.into_iter().map(|(invitee, _)| invitee).collect();
        (only(self.added), only(self.removed))
    }
}

/// Reads whom to add and take off, and says who would get an email about it.
pub(super) fn change(
    add: &[String],
    remove: &[String],
    officers: &[Officer],
    meeting: &Meeting,
) -> Result<(Changed, Mail)> {
    let officers = active(officers);
    let added = choose(add, |guest| search(guest, &officers), UNCHANGED)?;
    let removed = choose(remove, |guest| leaving(guest, &officers, meeting), UNCHANGED)?;
    if added.iter().any(|one| removed.contains(one)) {
        return Err(refuse("Dobby can't invite someone and take them off at once. Say which."));
    }
    let changed = Changed { added, removed };
    let after = match &meeting.guests {
        Some(guests) => Some(after(guests, &changed, &officers)?),
        None => None,
    };
    let reach = after.map(|after| {
        let people = officers.iter().filter(|officer| comes(&after, officer)).count();
        let outside = usize::try_from(after.emails).unwrap_or(usize::MAX);
        Reach { all: people.saturating_add(outside), outside }
    });
    let mail = Mail { was_on: meeting.send_invites, takes_off: !changed.removed.is_empty(), reach };
    Ok((changed, mail))
}

/// Whether an active officer is a guest, by name, with a team or with everyone.
fn comes(guests: &Guests, officer: &Officer) -> bool {
    let has = |list: &[Ref], id: &str| list.iter().any(|one| one.id == id);
    guests.everyone
        || has(&guests.officers, &officer.id)
        || officer.teams.iter().any(|team| has(&guests.teams, &team.id))
}

/// Whom a name means that should leave: first among the guests, so that "Sam" is the one Sam who comes.
fn leaving(guest: &str, officers: &[&Officer], meeting: &Meeting) -> Found {
    if let Some(guests) = &meeting.guests {
        let coming: Vec<_> =
            officers.iter().copied().filter(|officer| comes(guests, officer)).collect();
        let mut found = search(guest, &coming);
        found.retain(|(invitee, _)| match invitee {
            Invitee::User(_) => true,
            Invitee::Subteam(id) => guests.teams.iter().any(|team| team.id == *id),
        });
        if !found.is_empty() {
            return found;
        }
    }
    search(guest, officers)
}

/// The guests after the change. What the dashboard would refuse, and what changes nothing but could
/// email everyone, is told now.
fn after(guests: &Guests, changed: &Changed, officers: &[&Officer]) -> Result<Guests> {
    let (mut after, mut problems) = (guests.clone(), vec![]);
    let officer = |id: &String| officers.iter().find(|officer| officer.id == *id);
    for (invitee, name) in &changed.removed {
        let (list, id) = match invitee {
            Invitee::User(id) => (&mut after.officers, id),
            Invitee::Subteam(id) => (&mut after.teams, id),
        };
        let before = list.len();
        list.retain(|one| one.id != *id);
        if list.len() < before {
            continue;
        }
        let name = plain(&one_line(name, 80));
        problems.push(if officer(id).is_some_and(|officer| comes(guests, officer)) {
            format!("{name} is invited with a team or with everyone, not by name.")
        } else {
            format!("{name} isn't on the guest list of this meeting.")
        });
    }
    let left = after.clone();
    for (invitee, name) in &changed.added {
        let (is_guest, list, id) = match invitee {
            Invitee::User(id) => {
                let is_guest = officer(id).is_some_and(|officer| comes(&left, officer));
                (is_guest, &mut after.officers, id)
            }
            Invitee::Subteam(id) => {
                let is_guest = left.everyone || left.teams.iter().any(|team| team.id == *id);
                (is_guest, &mut after.teams, id)
            }
        };
        if is_guest {
            problems.push(format!("{} is a guest already.", plain(&one_line(name, 80))));
        }
        list.push(Ref { id: id.clone(), name: name.as_str().into() });
    }
    if problems.is_empty() {
        return Ok(after);
    }
    problems.push(UNCHANGED.into());
    Err(Error::new(ErrorKind::InvalidInput, PREPARING)
        .told("The guest list doesn't fit that. Look at the meeting on the dashboard.")
        .asking(problems.join("\n")))
}

/// How many guests an email goes to.
struct Reach {
    all: usize,
    /// Invited by address, not as an officer.
    outside: usize,
}

/// Who gets an email about a change. The dashboard emails all guests or nobody, also when only one
/// officer is added or taken off.
pub(super) struct Mail {
    was_on: bool,
    takes_off: bool,
    /// `None` if the dashboard doesn't say who is invited.
    reach: Option<Reach>,
}

impl Mail {
    /// What happens with emails, or without.
    pub(super) fn with(&self, emails: bool) -> String {
        if !emails {
            let text = if self.was_on {
                "Nobody gets one. From now on this meeting sends no emails at all, also not when \
                 it changes again or is cancelled."
            } else {
                "Nobody gets one, as before."
            };
            return text.into();
        }
        let mut text = match &self.reach {
            None => UNKNOWN.to_owned(),
            Some(Reach { all: 0, .. }) => "The meeting has no guests to email.".into(),
            Some(Reach { all: 1, outside: 0 }) => "This emails the one guest.".into(),
            Some(Reach { all: 1, .. }) => {
                "This emails the one guest, who is outside the club.".into()
            }
            Some(Reach { all, outside: 0 }) => {
                format!("This emails all {all} guests, none of them outside the club.")
            }
            Some(Reach { all, outside }) if all == outside => {
                format!("This emails all {all} guests, all of them outside the club.")
            }
            Some(Reach { all, outside }) => {
                format!("This emails all {all} guests, {outside} of them outside the club.")
            }
        };
        if !self.was_on && !matches!(self.reach, Some(Reach { all: 0, .. })) {
            text.push_str(" For some it can be the first invitation.");
        }
        if self.takes_off {
            text.push_str(" Whoever is taken off can get one too.");
        }
        text
    }

    /// When emails are only turned on. The dashboard compares the whole meeting, guest list
    /// included, with what it last emailed, and then emails everyone or nobody.
    pub(super) fn turned_on(&self) -> String {
        let mut text = self.with(true);
        if !matches!(self.reach, Some(Reach { all: 0, .. })) {
            text.push_str(" If guests were already emailed about exactly this, nobody gets one.");
        }
        text
    }

    /// Asked whenever the person didn't say it themselves: no choice is the usual one.
    pub(super) fn question(&self) -> Error {
        let question = format!(
            "Should Dobby email the guests about this? It is all of them or nobody.\n\
             **“Email them”:** {}\n**“No emails”:** {}\n{UNCHANGED}",
            self.with(true),
            self.with(false)
        );
        Error::new(ErrorKind::InvalidInput, PREPARING)
            .told("Say whether all guests get an email about it, or nobody. Then ask again.")
            .asking(question)
    }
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
