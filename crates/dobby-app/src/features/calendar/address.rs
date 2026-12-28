//! `/email`: where an officer's own meeting invitations go. The dashboard keeps the address, and Dobby
//! asks only for the person who used the command.

use super::{parse, refuse, to_value};
use crate::{
    App,
    command::{CommandCall, CommandHandler},
    dashboard::status::MEETING_GUESTS,
    features::tasks::text::plain,
    tool::{ApprovedCall, Proposal, ToolCall, ToolOutput, WriteTool},
};
use async_trait::async_trait;
use dobby_core::{
    ErrorKind, Result, Sensitive,
    ids::UserId,
    output::Message,
    ports::{dashboard::CalendarEmail, model::ToolDefinition},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use twilight_interactions::command::{CommandModel, CreateCommand};

const SET: &str = "set_calendar_address";
const TOO_OLD: &str = "That needs a newer version of the officer dashboard. Ask an admin to \
                       update it.";
/// The dashboard's limit.
const MAX_ADDRESS: usize = 254;

#[derive(CommandModel, CreateCommand)]
#[command(name = "email", desc = "See or choose where your own meeting invitations go")]
pub(super) struct EmailCommand {
    /// Another address for your invitations. Empty to see where they go now
    address: Option<String>,
    /// Go back to the address of your account on the dashboard
    reset: Option<bool>,
}

pub(super) struct Email;

#[async_trait]
impl CommandHandler for Email {
    async fn run(&self, app: &App, call: CommandCall) -> Result<Message> {
        let caller = call.caller;
        let EmailCommand { address, reset } = call.options()?;
        match (address, reset.unwrap_or(false)) {
            (Some(_), true) => Err(refuse("Give a new address or `reset`, not both.")),
            (None, false) => Ok(shown(&read(app, caller.user).await?)),
            (address, _) => {
                app.ask_approval(SET, caller, json!({"address": address}), vec![]).await
            }
        }
    }
}

async fn read(app: &App, person: UserId) -> Result<CalendarEmail> {
    app.need_from_dashboard(MEETING_GUESTS).await?;
    app.services.dashboard.calendar_email(person).await.map_err(|error| match error.kind() {
        // From a dashboard that doesn't say what it has.
        ErrorKind::NotFound => error.told(TOO_OLD),
        _ => error,
    })
}

fn shown(now: &CalendarEmail) -> Message {
    let bold = |address: &Sensitive| format!("**{}**", plain(address.expose()));
    let Some(used) = &now.effective_email else {
        return Message::new(
            "The dashboard has no address for your meeting invitations. Choose one with `/email \
             address`.",
        );
    };
    let text = match (&now.calendar_email, &now.account_email) {
        (Some(_), Some(account)) => format!(
            "You chose this one. `/email reset:True` goes back to your account's: {}.",
            bold(account)
        ),
        (Some(_), None) => "You chose this one.".into(),
        _ => "That is your account's address. `/email address` chooses another one.".into(),
    };
    Message::new(format!("Your meeting invitations go to {}. {text}", bold(used)))
}

/// Only for the command: the model never sees an address.
pub(super) fn definition() -> ToolDefinition {
    ToolDefinition {
        name: SET,
        description: "Changes where the person's own meeting invitations go.",
        parameters: json!({
            "type": "object",
            "properties": {
                "address": {
                    "type": ["string", "null"],
                    "description": "Null for the address of their account."
                }
            },
            "required": ["address"],
            "additionalProperties": false
        }),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wanted {
    /// `None` for the account's.
    address: Option<String>,
}

/// Whether it can be an address at all. The dashboard decides.
fn is_address(text: &str) -> bool {
    let is_plain =
        |c: char| (c.is_alphanumeric() || c.is_ascii_graphic()) && !"<>()[],;:\\\"|".contains(c);
    let Some((name, domain)) = text.split_once('@') else { return false };
    text.len() <= MAX_ADDRESS
        && text.chars().all(is_plain)
        && !name.is_empty()
        && !domain.contains('@')
        && domain.contains('.')
        && domain.split('.').all(|part| !part.is_empty())
}

pub(super) struct SetAddress;

#[async_trait]
impl WriteTool for SetAddress {
    fn for_model(&self) -> bool {
        false
    }

    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal> {
        let wanted: Wanted = parse(call.arguments.0)?;
        let now = read(app, call.caller.user).await?;
        let address = wanted.address.map(|address| address.trim().to_lowercase());
        if address.as_ref().is_some_and(|address| !is_address(address)) {
            return Err(refuse("That is no email address. It looks like `name@example.org`."));
        }
        let account = now.account_email.as_ref().map(Sensitive::expose);
        let Some(new) = address.as_deref().or(account) else {
            return Err(refuse("Your account on the dashboard has no address. Choose one here."));
        };
        let used = now.effective_email.as_ref().map(Sensitive::expose);
        if used.is_some_and(|used| used.eq_ignore_ascii_case(new)) {
            return Err(refuse("Your meeting invitations go there already."));
        }
        let text = format!("Now: {}\nFrom now on: {new}", used.unwrap_or("no address"));
        let card = Message::new("**Your meeting invitations.** I'd send them to another address:")
            .exact(&text);
        Ok(Proposal { parameters: to_value(&Wanted { address })?, card })
    }

    fn target(&self, _: &Value) -> Result<String> {
        Ok("calendar-address:own".into())
    }

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        let Wanted { address } = parse(call.parameters.0.clone())?;
        let address = address.map(Sensitive::from);
        let dashboard = &app.services.dashboard;
        // For whoever asked: nothing in the parameters can name someone else.
        let set = dashboard.set_calendar_email(call.for_dashboard(), address.as_ref()).await;
        set.map_err(|error| match error.kind() {
            ErrorKind::Conflict => {
                error.told("That address belongs to another officer. Use one of your own.")
            }
            ErrorKind::InvalidInput => {
                error.told("The dashboard doesn't take that address. Use one that gets emails.")
            }
            _ => error,
        })?;
        Ok(Message::new("Dobby has done it! Your meeting invitations go there now.").into())
    }
}
