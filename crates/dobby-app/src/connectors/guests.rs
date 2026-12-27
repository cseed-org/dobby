//! Approving or declining one guest of an event on Luma.

use super::{
    actions::luma,
    answer,
    luma::{CONTEXT, all, invalid, one_event, status},
};
use crate::{
    App,
    tool::{ApprovedCall, Proposal, ToolCall, ToolOutput, WriteTool},
};
use async_trait::async_trait;
use dobby_core::{Error, ErrorKind, Hidden, Result, output::Message, ports::connectors::Service};
use serde_json::{Value, json};

pub struct Decide;

fn parameter<'a>(parameters: &'a Value, name: &str) -> Result<&'a str> {
    parameters[name].as_str().ok_or(Error::new(ErrorKind::InvalidInput, CONTEXT))
}

#[async_trait]
impl WriteTool for Decide {
    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal> {
        let arguments = &call.arguments.0;
        let (decision, question, after) = match arguments["decision"].as_str() {
            Some("approve") => (
                "approved",
                "Approve this guest on Luma?",
                "Luma tells them that they are going. If their ticket costs money, Luma charges them now.",
            ),
            Some("decline") => (
                "declined",
                "Decline this guest on Luma?",
                "Luma tells them. If they paid, they get no refund this way: do that on Luma.",
            ),
            _ => return Err(invalid("Say whether to approve or to decline them.")),
        };
        let wanted = arguments["guest"].as_str().unwrap_or_default().trim().to_lowercase();
        if wanted.is_empty() {
            return Err(invalid("Say which guest, by their whole name or email address."));
        }
        let event = one_event(app, arguments).await?;
        let guests = all(app, luma::GUESTS, json!({"event_id": event.id})).await?;
        let is_wanted =
            |field: &Value| field.as_str().is_some_and(|text| text.trim().to_lowercase() == wanted);
        let mut found = guests
            .iter()
            .filter(|guest| is_wanted(&guest["user_name"]) || is_wanted(&guest["user_email"]));
        let guest =
            found.next().ok_or(Error::new(ErrorKind::NotFound, CONTEXT).told(
                "Dobby found no guest of that event with exactly that name or email address.",
            ))?;
        if found.next().is_some() {
            return Err(invalid("Several guests have that name. Give the email address."));
        }
        let id = guest["id"].as_str().filter(|id| answer::is_id(id));
        let id = id.ok_or(Error::new(ErrorKind::Unavailable, CONTEXT))?;
        let before = guest["approval_status"].as_str();
        let before = before.ok_or(Error::new(ErrorKind::Unavailable, CONTEXT))?;
        if before == decision {
            return Err(invalid("That is already so on Luma. Nothing to do."));
        }
        // Guests type their name themselves, so only the address tells who it is.
        let name = guest["user_name"].as_str().unwrap_or("(no name)");
        let who = format!("{name}\n{}", guest["user_email"].as_str().unwrap_or("(no address)"));
        let never_said_yes = match before {
            "invited" => "\n**Careful:** They were invited and never answered.",
            "declined" => {
                "\n**Careful:** They are not going: they cancelled, or someone declined them."
            }
            _ => "",
        };
        let never_said_yes = if decision == "approved" { never_said_yes } else { "" };
        let zone = app.time_zone().await?;
        let card = Message::new(question)
            .exact(&who)
            .then(format!("Now: {}. Event on {}:", status(guest), event.day(&zone)))
            .exact(&event.name)
            .then(after)
            .then(never_said_yes);
        let parameters =
            json!({"event": event.id, "guest": id, "before": before, "decision": decision});
        Ok(Proposal { parameters: Hidden(parameters), card })
    }

    fn target(&self, parameters: &Value) -> Result<String> {
        Ok(format!("luma:{}", parameter(parameters, "event")?))
    }

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        let parameters = &call.parameters.0;
        let (event, id) = (parameter(parameters, "event")?, parameter(parameters, "guest")?);
        // They can have cancelled since the card. So far nothing is changed.
        let asked = json!({"event_id": event, "id": id});
        let guest = app.call_service(Service::Luma, luma::GUEST, asked).await;
        let guest = guest.map_err(|error| {
            if error.kind().had_no_effect() {
                return error;
            }
            error.with_kind(ErrorKind::Conflict).told(
                "Dobby couldn't check the guest again, so nothing was changed. Ask once more.",
            )
        })?;
        let now = guest["approval_status"]
            .as_str()
            .ok_or(Error::new(ErrorKind::Conflict, CONTEXT).told(
                "Luma didn't say what the guest's status is now, so Dobby changed nothing.",
            ))?;
        if now != parameter(parameters, "before")? {
            return Err(Error::new(ErrorKind::Conflict, CONTEXT).told(
                "The guest's answer changed in the meantime, so Dobby left it. Ask once more.",
            ));
        }
        let decision = parameter(parameters, "decision")?;
        let change = json!({"event_id": event, "guest_id": id, "status": decision});
        app.call_service(Service::Luma, luma::DECIDE, change).await?;
        let done = if decision == "approved" {
            "The guest is approved on Luma."
        } else {
            "The guest is declined on Luma."
        };
        Ok(Message::new(done).into())
    }
}
