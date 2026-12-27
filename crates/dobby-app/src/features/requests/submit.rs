//! Sending a request to the dashboard, once the person approved the card.

use super::{
    draft::{self, Draft, Kind, MAX_RECEIPT_BYTES, MAX_RECEIPTS, ReceiptAt},
    follow, read,
};
use crate::{
    App,
    tool::{ApprovedCall, Effect, Proposal, ToolCall, ToolOutput, ToolSpec, WriteTool},
};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Hidden, Result,
    access::AccessLevel,
    action::ApprovalRule,
    form::{Answers, Field, FieldKind},
    ids::UserId,
    output::Message,
    ports::{
        dashboard::{
            DesignType, NewDesign, NewPurchase, Purchase, PurchaseType, Reader, Receipt, Ref,
            Urgency,
        },
        discord::{Destination, MessageRef},
        model::ToolDefinition,
    },
};
use jiff::civil::Date;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::fmt::Write as _;

const PURCHASE: &str = "submit_purchase_request";
const DESIGN: &str = "submit_design_request";
const PREPARING: &str = "preparing a request";
const FILE_GONE: &str = "Dobby can't find one of the receipts in our DM any more, so nothing was \
                         sent. Start again with `/request` and send it once more.";

pub fn tools() -> Vec<ToolSpec> {
    let tool = |name, handler| ToolSpec {
        definition: ToolDefinition {
            name,
            description: "Sends what Dobby's own form asked for.",
            parameters: json!({
                "type": "object",
                "properties": {},
                "required": [],
                "additionalProperties": false
            }),
        },
        access: AccessLevel::Officer,
        effect: Effect::Write(ApprovalRule::Requester, handler),
    };
    vec![tool(PURCHASE, Box::new(SubmitPurchase)), tool(DESIGN, Box::new(SubmitDesign))]
}

/// What the tools get and what is stored with the approval.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PurchaseParameters {
    request: NewPurchase,
    receipts: Vec<ReceiptAt>,
}

pub fn parse<T: DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value)
        .map_err(|error| Error::new(ErrorKind::InvalidInput, PREPARING).caused_by(error))
}

fn to_value(value: &impl Serialize) -> Result<Value> {
    serde_json::to_value(value).map_err(|error| Error::internal(PREPARING).caused_by(error))
}

fn refuse(told: &'static str) -> Error {
    Error::new(ErrorKind::InvalidInput, PREPARING).told(told)
}

/// The tool and its arguments for a request with all its answers.
pub fn arguments(draft: &Draft) -> Result<(&'static str, Value)> {
    let missing = || Error::internal("finishing a request: an answer is missing");
    match draft.kind {
        Kind::Purchase => {
            let request = draft.purchase().ok_or_else(missing)?;
            let receipts = draft.receipts.clone();
            Ok((PURCHASE, to_value(&PurchaseParameters { request, receipts })?))
        }
        Kind::Design => Ok((DESIGN, to_value(&draft.design().ok_or_else(missing)?)?)),
    }
}

async fn today(app: &App) -> Result<Date> {
    Ok(app.now().to_zoned_datetime(app.time_zone().await?).date())
}

/// The event's name as it is now.
async fn event_name(app: &App, person: UserId, id: Option<&str>) -> Result<Option<String>> {
    let Some(id) = id else { return Ok(None) };
    let event = app.services.dashboard.event(Reader::Officer(person), id).await?;
    let event = event.ok_or_else(|| refuse("That event isn't on the dashboard any more."))?;
    Ok(Some(event.name.into_exposed()))
}

fn name_of(choices: &[Ref], id: &str) -> Result<String> {
    let found = choices.iter().find(|it| it.id == id);
    let found = found.ok_or_else(|| {
        refuse("The fund or the kind of cost can't be used any more. Start again with `/request`.")
    })?;
    Ok(found.name.expose().to_owned())
}

struct SubmitPurchase;

#[async_trait]
impl WriteTool for SubmitPurchase {
    fn for_model(&self) -> bool {
        false
    }

    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal> {
        let person = call.caller.user;
        let mut parameters: PurchaseParameters = parse(call.arguments.0)?;
        let request = &mut parameters.request;
        request.submit = true;
        draft::check_purchase(request, today(app).await?).map_err(refuse)?;
        if parameters.receipts.len() > MAX_RECEIPTS {
            return Err(refuse("A request can have at most 5 files."));
        }
        // Only files that this person sent to Dobby can go out in their name.
        for receipt in &parameters.receipts {
            find_receipt(app, person, receipt).await?;
        }
        let options = app.services.dashboard.request_options(person).await?;
        let account = name_of(&options.expense_accounts, &request.expense_account_id)?;
        let fund = name_of(&options.funds, &request.fund_id)?;
        let event = event_name(app, person, request.event_id.as_deref()).await?;

        let total = i64::from(request.quantity) * request.unit_cost_cents + request.tax_ship_cents;
        let mut text = format!(
            "Title: {}\nPaid by: {}\nShop: {}",
            request.title,
            match request.kind {
                PurchaseType::Reimbursement => "you, and the club pays you back",
                PurchaseType::ClubPurchase => "the club",
            },
            request.vendor
        );
        if let Some(link) = &request.item_url {
            let _ = write!(text, "\nLink: {link}");
        }
        let _ = write!(
            text,
            "\nPrice: {} × {}\nTax and shipping: {}\nTotal: {}\nKind of cost: {account}\nFund: {fund}",
            request.quantity,
            read::dollars(request.unit_cost_cents),
            read::dollars(request.tax_ship_cents),
            read::dollars(total)
        );
        if let Some(event) = event {
            let _ = write!(text, "\nEvent: {event}");
        }
        if let Some(day) = request.needed_by {
            let _ = write!(text, "\nNeeded by: {}", read::show_day(day));
        }
        let _ = write!(text, "\nReason: {}", request.justification);
        for receipt in &parameters.receipts {
            let _ = write!(text, "\nFile: {}", receipt.name);
        }
        let card = Message::new("**Purchase request.** I'd send this for approval:").exact(&text);
        Ok(Proposal { parameters: Hidden(to_value(&parameters)?), card })
    }

    fn target(&self, _: &Value) -> Result<String> {
        Ok("purchase_request:new".into())
    }

    fn fields(&self, parameters: &Value) -> Option<Vec<Field>> {
        let request = parse::<PurchaseParameters>(parameters.clone()).ok()?.request;
        let amount = |cents| FieldKind::Line(read::dollars(cents).into());
        Some(vec![
            Field::new("title", "What to buy", FieldKind::Line(request.title.into())),
            Field::new("vendor", "Shop or company", FieldKind::Line(request.vendor.into())),
            Field::new("unit", "Price of one", amount(request.unit_cost_cents)),
            Field::new("extra", "Tax and shipping", amount(request.tax_ship_cents)),
            Field::new("reason", "What it is for", FieldKind::Text(request.justification.into())),
        ])
    }

    fn edited(&self, parameters: Value, answers: &Answers) -> Result<Value> {
        let mut parameters: PurchaseParameters = parse(parameters)?;
        let request = &mut parameters.request;
        let text = |name| answers.text(name).unwrap_or_default().trim().to_owned();
        let amount = |name| {
            let unclear = "Dobby couldn't read that amount. Write it like `12.50`.";
            read::money(&text(name)).ok_or_else(|| refuse(unclear))
        };
        request.title = text("title");
        request.vendor = text("vendor");
        request.justification = text("reason");
        request.unit_cost_cents = amount("unit")?;
        request.tax_ship_cents = amount("extra")?;
        to_value(&parameters)
    }

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        let PurchaseParameters { mut request, receipts } = parse(call.parameters.0.clone())?;
        // Every file first: without one of them, nothing is sent.
        let mut files = vec![];
        for receipt in &receipts {
            files.push(download(app, call.requester, receipt).await?);
        }
        request.submit = files.is_empty();
        let by = call.for_dashboard();
        let dashboard = &app.services.dashboard;
        let made = match dashboard.create_purchase(by.clone(), &request).await {
            Ok(made) => made,
            Err(error) => {
                return Err(not_followed(app, call.requester, &request.title, error).await);
            }
        };
        // Now, in case Dobby stops before the end: they can finish it on the dashboard.
        follow::remember_purchase(app, call.requester, &made).await;
        let sent = async {
            for (number, file) in (1..).zip(&files) {
                let by = by.step(&format!("receipt-{number}"));
                dashboard.attach_receipt(by, &made.id, file).await?;
            }
            if files.is_empty() {
                return Ok(made.clone());
            }
            dashboard.submit_purchase(by.step("submit"), &made.id).await
        };
        let result: Result<Purchase> = sent.await;
        let saved = result.as_ref().unwrap_or(&made);
        follow::remember_purchase(app, call.requester, saved).await;
        let message = match &result {
            Ok(sent) => Message::new(format!(
                "Request **{}** is on its way! Dobby will tell you when something happens with it.",
                sent.number
            )),
            Err(error) => {
                tracing::warn!(%error, "a request was saved, but not completely sent");
                Message::new(format!(
                    "Request **{}** is saved on the dashboard, but Dobby couldn't finish sending it. \
                     Open it there, check its files and submit it.",
                    made.number
                ))
            }
        };
        Ok(ToolOutput { message, for_model: None, external_id: Some(made.id) })
    }
}

/// When it isn't known whether the request arrived, Dobby has no ID to follow it by, and says so. The
/// card says the rest.
async fn not_followed(app: &App, person: UserId, title: &str, error: Error) -> Error {
    if error.kind().had_no_effect() {
        return error;
    }
    let message = Message::new(format!(
        "Dobby doesn't know whether your request **{title}** arrived, so it can't send you news about \
         it. If it is on the dashboard, look there how it goes."
    ));
    if let Err(error) = app.services.discord.send(Destination::Person(person), &message).await {
        tracing::warn!(%error, "someone doesn't know that their request isn't followed");
    }
    error
}

/// The file as Discord has it now, if this person sent it to Dobby.
async fn find_receipt(
    app: &App,
    person: UserId,
    receipt: &ReceiptAt,
) -> Result<dobby_core::ports::discord::Attachment> {
    let at = MessageRef { channel: receipt.channel, message: receipt.message };
    // Nothing has been sent yet, whatever goes wrong here.
    let lost = |error: Error| {
        Error::new(ErrorKind::NotFound, "reading a receipt's message")
            .told("Dobby couldn't read a receipt from Discord, so nothing was sent. Try it again.")
            .caused_by(error)
    };
    let gone = || Error::new(ErrorKind::NotFound, "finding a receipt").told(FILE_GONE);
    let message = app.services.discord.message(at).await.map_err(lost)?.ok_or_else(gone)?;
    let is_theirs = message.author == person && message.guild.is_none();
    let mut files = message.attachments.into_iter().filter(|_| is_theirs);
    files
        .find(|file| file.name.expose() == receipt.name && file.bytes == receipt.bytes)
        .ok_or_else(gone)
}

async fn download(app: &App, person: UserId, receipt: &ReceiptAt) -> Result<Receipt> {
    let file = find_receipt(app, person, receipt).await?;
    let failed = |error: Option<Error>| {
        let refused = Error::new(ErrorKind::NotFound, "downloading a receipt").told(FILE_GONE);
        match error {
            Some(error) => refused.caused_by(error),
            None => refused,
        }
    };
    let bytes = app.services.discord.download(&file, MAX_RECEIPT_BYTES).await;
    let bytes = bytes.map_err(|error| failed(Some(error)))?;
    let content_type = read::file_type(&bytes).ok_or_else(|| failed(None))?;
    Ok(Receipt { name: file.name, content_type, bytes })
}

struct SubmitDesign;

#[async_trait]
impl WriteTool for SubmitDesign {
    fn for_model(&self) -> bool {
        false
    }

    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal> {
        let request: NewDesign = parse(call.arguments.0)?;
        draft::check_design(&request, today(app).await?).map_err(refuse)?;
        let event = event_name(app, call.caller.user, request.event_id.as_deref()).await?;
        let kind = match request.kind {
            DesignType::Poster => "poster",
            DesignType::Social => "social media",
            DesignType::Slides => "slides",
            DesignType::Merch => "merch",
            DesignType::Video => "video",
            DesignType::Other => "something else",
        };
        let mut text = format!("Title: {}\nKind: {kind}", request.title);
        if let Some(formats) = &request.formats {
            let _ = write!(text, "\nFormats: {formats}");
        }
        if let Some(day) = request.due_date {
            let _ = write!(text, "\nNeeded by: {}", read::show_day(day));
        }
        let urgency = match request.urgency {
            Urgency::Normal => "normal",
            Urgency::High => "high",
        };
        let _ = write!(text, "\nUrgency: {urgency}");
        if let Some(event) = event {
            let _ = write!(text, "\nEvent: {event}");
        }
        let _ = write!(text, "\nWhat it should show: {}", request.brief);
        let card = Message::new("**Design request.** I'd send this to the designers:").exact(&text);
        Ok(Proposal { parameters: Hidden(to_value(&request)?), card })
    }

    fn target(&self, _: &Value) -> Result<String> {
        Ok("design_request:new".into())
    }

    fn fields(&self, parameters: &Value) -> Option<Vec<Field>> {
        let request = parse::<NewDesign>(parameters.clone()).ok()?;
        let formats = request.formats.unwrap_or_default();
        Some(vec![
            Field::new("title", "Title", FieldKind::Line(request.title.into())),
            Field::new("formats", "Sizes or formats", FieldKind::Line(formats.into())).optional(),
            Field::new("brief", "What it should show", FieldKind::Text(request.brief.into())),
        ])
    }

    fn edited(&self, parameters: Value, answers: &Answers) -> Result<Value> {
        let mut request: NewDesign = parse(parameters)?;
        let text = |name| answers.text(name).map(|text| text.trim().to_owned());
        request.title = text("title").unwrap_or_default();
        request.brief = text("brief").unwrap_or_default();
        request.formats = text("formats");
        to_value(&request)
    }

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        let request: NewDesign = parse(call.parameters.0.clone())?;
        let made = app.services.dashboard.create_design(call.for_dashboard(), &request).await;
        let made = match made {
            Ok(made) => made,
            Err(error) => {
                return Err(not_followed(app, call.requester, &request.title, error).await);
            }
        };
        follow::remember_design(app, call.requester, &made).await;
        let message = Message::new(
            "The designers have your request! Dobby will tell you when something happens with it.",
        );
        Ok(ToolOutput { message, for_model: None, external_id: Some(made.id) })
    }
}
