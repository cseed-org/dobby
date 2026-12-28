//! Meetings with their guests, and where each officer's invitations go.

use super::{DashboardState, apply, found, refuse, what};
use dobby_core::{
    ErrorKind, Result, Sensitive,
    ids::UserId,
    ports::dashboard::{
        Approved, CalendarEmail, Guests, Invitee, Meeting, MeetingChange, MeetingKind, Moment,
        NewMeeting, Ref, Revision,
    },
};

/// The longest address that the dashboard takes.
const MAX_ADDRESS: usize = 254;

impl DashboardState {
    /// Refuses whom the dashboard doesn't know.
    fn guests(&self, invitees: &[Invitee]) -> Result<Guests> {
        let mut guests = Guests::default();
        for invitee in invitees {
            let (list, guest) = match invitee {
                Invitee::User(id) => {
                    (&mut guests.officers, self.active(std::slice::from_ref(id)).pop())
                }
                Invitee::Subteam(id) => {
                    let mut teams = self.officers.iter().flat_map(|officer| &officer.teams);
                    (&mut guests.teams, teams.find(|team| team.id == *id).cloned())
                }
            };
            list.push(guest.ok_or(refuse(ErrorKind::InvalidInput))?);
        }
        Ok(guests)
    }

    fn meeting(&self, id: &str) -> Result<Meeting> {
        let meeting = self.meetings.iter().find(|meeting| meeting.id == id).cloned();
        meeting.ok_or(refuse(ErrorKind::NotFound))
    }

    pub(super) fn create_meeting(
        &mut self,
        by: &Approved<'_>,
        new: &NewMeeting,
    ) -> Result<Meeting> {
        let what = what("new meeting", "", new);
        if let Some(id) = self.repeated(by, &what)? {
            return self.meeting(&id);
        }
        let id = self.next_id("meeting");
        let meeting = Meeting {
            id: id.clone(),
            calendar_key: new.calendar_key.clone(),
            title: new.title.as_str().into(),
            starts_at: new.starts_at,
            ends_at: new.ends_at,
            all_day: matches!(new.starts_at, Some(Moment::On(_))),
            tentative_from: new.tentative_from,
            tentative_to: new.tentative_to,
            location: new.location.clone().unwrap_or_default().into(),
            kind: MeetingKind::Meeting,
            done: false,
            source_kind: "manual".into(),
            source_id: None,
            send_invites: new.send_invites,
            guests: Some(self.guests(&new.invitees)?),
            editable: true,
            updated_at: self.next(),
        };
        self.meetings.push(meeting);
        self.save(by, what, &id);
        self.meeting(&id)
    }

    pub(super) fn change_meeting(
        &mut self,
        by: &Approved<'_>,
        id: &str,
        seen: &Revision,
        change: &MeetingChange,
    ) -> Result<Meeting> {
        let what = what("meeting", id, &(seen, change));
        if self.repeated(by, &what)?.is_some() {
            return self.meeting(id);
        }
        let (next, added) = (self.next(), self.guests(&change.add_invitees)?);
        let is_it = |meeting: &Meeting| meeting.id == id;
        let meeting = found(&mut self.meetings, is_it, seen, |meeting| &meeting.updated_at)?;
        if !meeting.editable {
            return Err(refuse(ErrorKind::NotAllowed));
        }
        if meeting.send_invites && change.send_invites.is_none() {
            return Err(refuse(ErrorKind::InvalidInput));
        }
        if !change.add_invitees.is_empty() || !change.remove_invitees.is_empty() {
            let before = meeting.guests.clone().unwrap_or_default();
            meeting.guests = Some(changed(before, added, change)?);
        }
        if let Some(title) = &change.title {
            meeting.title = title.as_str().into();
        }
        if let Some(location) = &change.location {
            meeting.location = location.as_str().into();
        }
        apply(&change.starts_at, &mut meeting.starts_at);
        apply(&change.ends_at, &mut meeting.ends_at);
        apply(&change.tentative_from, &mut meeting.tentative_from);
        apply(&change.tentative_to, &mut meeting.tentative_to);
        meeting.send_invites = change.send_invites.unwrap_or(false);
        meeting.updated_at = next;
        self.save(by, what, id);
        self.meeting(id)
    }

    /// The ID on the dashboard of an officer who was let in.
    fn id_of(&self, officer: UserId) -> String {
        let known = self.officers.iter().find(|known| known.discord_id == Some(officer));
        known.map(|known| known.id.clone()).unwrap_or_default()
    }

    pub(super) fn calendar_email(&self, officer: UserId) -> CalendarEmail {
        let id = self.id_of(officer);
        let account = self.addresses.iter().find(|(_, whose)| **whose == id);
        let account = account.map(|(address, _)| Sensitive::from(address.as_str()));
        let chosen = self.calendar_emails.get(&id).map(|it| Sensitive::from(it.as_str()));
        CalendarEmail {
            effective_email: chosen.clone().or_else(|| account.clone()),
            account_email: account,
            calendar_email: chosen,
        }
    }

    pub(super) fn set_calendar_email(
        &mut self,
        by: &Approved<'_>,
        address: Option<&Sensitive>,
    ) -> Result<CalendarEmail> {
        let address = address.map(|address| address.expose().trim().to_lowercase());
        let what = what("calendar email", "", &address);
        if self.repeated(by, &what)?.is_some() {
            return Ok(self.calendar_email(by.officer()));
        }
        let id = self.id_of(by.officer());
        if let Some(address) = &address {
            if !address.contains('@') || address.len() > MAX_ADDRESS {
                return Err(refuse(ErrorKind::InvalidInput));
            }
            let is_account = self.addresses.get(address).is_some_and(|whose| *whose != id);
            let mut chosen = self.calendar_emails.iter();
            if is_account || chosen.any(|(whose, known)| *whose != id && known == address) {
                return Err(refuse(ErrorKind::Conflict));
            }
        }
        match address.filter(|address| !self.addresses.contains_key(address)) {
            Some(address) => self.calendar_emails.insert(id.clone(), address),
            None => self.calendar_emails.remove(&id),
        };
        self.save(by, what, &id);
        Ok(self.calendar_email(by.officer()))
    }
}

/// Only those invited by name can be taken off, and nobody twice at once.
fn changed(mut guests: Guests, added: Guests, change: &MeetingChange) -> Result<Guests> {
    if change.add_invitees.iter().any(|one| change.remove_invitees.contains(one)) {
        return Err(refuse(ErrorKind::InvalidInput));
    }
    for gone in &change.remove_invitees {
        let (list, id) = match gone {
            Invitee::User(id) => (&mut guests.officers, id),
            Invitee::Subteam(id) => (&mut guests.teams, id),
        };
        let at = list.iter().position(|one| one.id == *id);
        list.remove(at.ok_or(refuse(ErrorKind::InvalidInput))?);
    }
    let add = |list: &mut Vec<Ref>, added: Vec<Ref>| {
        for one in added {
            if list.iter().all(|known| known.id != one.id) {
                list.push(one);
            }
        }
    };
    add(&mut guests.officers, added.officers);
    add(&mut guests.teams, added.teams);
    Ok(guests)
}
