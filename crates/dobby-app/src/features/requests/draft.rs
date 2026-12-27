//! The questions of a request, one by one. Everything a question needs was read when the request was
//! started, so an answer depends only on what is stored.

use super::read;
use dobby_core::{
    ids::{ChannelId, MessageId},
    ports::dashboard::{DesignType, NewDesign, NewPurchase, PurchaseType, Ref, Urgency},
};
use jiff::civil::Date;
use serde::{Deserialize, Serialize};
use std::fmt::{self, Write as _};

pub const MAX_RECEIPTS: usize = 5;
pub const MAX_RECEIPT_BYTES: u64 = 10 * 1024 * 1024;
/// The dashboard's limits.
const MAX_TITLE: usize = 200;
const MAX_TEXT: usize = 4000;
const MAX_FORMATS: usize = 500;
const MAX_QUANTITY: u32 = 10_000;
const MAX_LINK: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Purchase,
    Design,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Payer,
    Title,
    Vendor,
    Link,
    Quantity,
    UnitCost,
    Extra,
    Account,
    Fund,
    Event,
    Due,
    Reason,
    Receipts,
    DesignKind,
    Formats,
    Urgency,
}

/// Something on the dashboard to choose.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    pub name: String,
}

impl From<Ref> for Choice {
    fn from(it: Ref) -> Self {
        Self { id: it.id, name: it.name.into_exposed() }
    }
}

/// Where a receipt is in the DM. The file itself is never stored: it is read from there again.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiptAt {
    pub channel: ChannelId,
    pub message: MessageId,
    pub name: String,
    pub bytes: u64,
}

/// `Debug` hides everything but the step.
#[derive(Clone, Serialize, Deserialize)]
pub struct Draft {
    pub kind: Kind,
    pub step: Step,
    accounts: Vec<Choice>,
    funds: Vec<Choice>,
    events: Vec<Choice>,
    payer: Option<PurchaseType>,
    design: Option<DesignType>,
    urgency: Option<Urgency>,
    title: String,
    vendor: String,
    link: Option<String>,
    quantity: u32,
    unit_cents: i64,
    extra_cents: i64,
    account: Option<String>,
    fund: Option<String>,
    event: Option<String>,
    due: Option<Date>,
    reason: String,
    formats: Option<String>,
    pub receipts: Vec<ReceiptAt>,
}

impl fmt::Debug for Draft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Draft").field("step", &self.step).finish_non_exhaustive()
    }
}

/// What an answer did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Ask the draft's question now.
    Asks,
    /// It was the last one.
    Complete,
    Cancelled,
    /// It didn't fit. Nothing changed.
    Again(&'static str),
}

impl Draft {
    pub fn new(kind: Kind, accounts: Vec<Choice>, funds: Vec<Choice>, events: Vec<Choice>) -> Self {
        // Nobody has to choose the only one there is.
        let only = |choices: &[Choice]| match choices {
            [one] => Some(one.id.clone()),
            _ => None,
        };
        let (account, fund) = (only(&accounts), only(&funds));
        let step = match kind {
            Kind::Purchase => Step::Payer,
            Kind::Design => Step::DesignKind,
        };
        Self {
            kind,
            step,
            accounts,
            funds,
            events,
            payer: None,
            design: None,
            urgency: None,
            title: String::new(),
            vendor: String::new(),
            link: None,
            quantity: 1,
            unit_cents: 0,
            extra_cents: 0,
            account,
            fund,
            event: None,
            due: None,
            reason: String::new(),
            formats: None,
            receipts: vec![],
        }
    }

    fn steps(&self) -> Vec<Step> {
        use Step::{
            Account, DesignKind, Due, Event, Extra, Formats, Fund, Link, Payer, Quantity, Reason,
            Receipts, Title, UnitCost, Urgency, Vendor,
        };
        let mut steps = match self.kind {
            Kind::Purchase => vec![
                Payer, Title, Vendor, Link, Quantity, UnitCost, Extra, Account, Fund, Event, Due,
                Reason, Receipts,
            ],
            Kind::Design => vec![DesignKind, Title, Reason, Formats, Due, Event, Urgency],
        };
        steps.retain(|step| match step {
            Account => self.accounts.len() != 1,
            Fund => self.funds.len() != 1,
            Event => !self.events.is_empty(),
            _ => true,
        });
        steps
    }

    pub fn question(&self) -> String {
        let steps = self.steps();
        let at = steps.iter().position(|step| *step == self.step).unwrap_or_default();
        let is_design = self.kind == Kind::Design;
        let mut text = format!("**{} of {}.** ", at + 1, steps.len());
        text.push_str(match self.step {
            Step::Payer => "Who pays?\n1. I pay, and the club pays me back\n2. The club buys it",
            Step::Title if is_design => "What is it? A short title.",
            Step::Title => "What do you want to buy? A short title.",
            Step::Vendor => "Which shop or company?",
            Step::Link => "A link to it? Or `skip`.",
            Step::Quantity => "How many?",
            Step::UnitCost => "What does one cost? For example `12.50`.",
            Step::Extra => "Tax and shipping together? Or `skip` if there is none.",
            Step::Account => "Which kind of cost is it?",
            Step::Fund => "Which fund pays?",
            Step::Event => "Is it for one of these events? Or `skip`.",
            Step::Due if is_design => "When do you need it? For example `Jan 12`, or `skip`.",
            Step::Due => "When is it needed? For example `Jan 12`, or `skip`.",
            Step::Reason if is_design => {
                "What should it show and say? Everything a designer needs to know."
            }
            Step::Reason => "What is it for? The approver reads this.",
            Step::Receipts => {
                "Send your receipts or quotes here: PDF or photo, at most 5. Then write `done`. \
                 If you have none, write `done` now."
            }
            Step::DesignKind => {
                "What kind of design?\n1. Poster\n2. Social media\n3. Slides\n4. Merch\n5. Video\n\
                 6. Something else"
            }
            Step::Formats => "Which sizes or formats? For example `11x17, Instagram`. Or `skip`.",
            Step::Urgency => "How urgent is it?\n1. Normal\n2. High",
        });
        let choices = self.choices().iter();
        for (number, choice) in (1..).zip(choices) {
            let _ = write!(text, "\n{number}. {}", choice.name);
        }
        text
    }

    fn choices(&self) -> &[Choice] {
        match self.step {
            Step::Account => &self.accounts,
            Step::Fund => &self.funds,
            Step::Event => &self.events,
            _ => &[],
        }
    }

    /// Takes the answer to the question it is at, and goes to the next one.
    pub fn answer(&mut self, text: &str, today: Date) -> Outcome {
        let text = text.trim();
        let word = text.to_lowercase();
        match &*word {
            "cancel" => return Outcome::Cancelled,
            "back" => {
                let steps = self.steps();
                let at = steps.iter().position(|step| *step == self.step).unwrap_or_default();
                let Some(before) = at.checked_sub(1) else {
                    return Outcome::Again(
                        "This is the first question. `cancel` drops the request.",
                    );
                };
                self.step = steps[before];
                return Outcome::Asks;
            }
            _ => {}
        }
        let taken = match (self.is_optional(), &*word) {
            (true, "skip") => {
                self.clear();
                Ok(())
            }
            (false, "skip") => Err("Dobby needs an answer to this one."),
            _ => self.take(text, today),
        };
        if let Err(problem) = taken {
            return Outcome::Again(problem);
        }
        let steps = self.steps();
        let next = steps.iter().skip_while(|step| **step != self.step).nth(1);
        let Some(next) = next else { return Outcome::Complete };
        self.step = *next;
        Outcome::Asks
    }

    const fn is_optional(&self) -> bool {
        matches!(self.step, Step::Link | Step::Extra | Step::Event | Step::Due | Step::Formats)
    }

    /// `skip` also takes back an earlier answer, after `back`.
    fn clear(&mut self) {
        match self.step {
            Step::Link => self.link = None,
            Step::Extra => self.extra_cents = 0,
            Step::Event => self.event = None,
            Step::Due => self.due = None,
            Step::Formats => self.formats = None,
            _ => {}
        }
    }

    fn take(&mut self, text: &str, today: Date) -> Result<(), &'static str> {
        const PRICE: &str = "Dobby couldn't read that amount. Write it like `12.50`.";
        const NUMBER: &str = "Write the number of your choice.";
        const DAY: &str =
            "Dobby couldn't read that as a day from today on. Write it like `Jan 12`.";
        match self.step {
            Step::Payer => {
                self.payer = Some(match text {
                    "1" => PurchaseType::Reimbursement,
                    "2" => PurchaseType::ClubPurchase,
                    _ => return Err(NUMBER),
                });
            }
            Step::DesignKind => {
                self.design = Some(match text {
                    "1" => DesignType::Poster,
                    "2" => DesignType::Social,
                    "3" => DesignType::Slides,
                    "4" => DesignType::Merch,
                    "5" => DesignType::Video,
                    "6" => DesignType::Other,
                    _ => return Err(NUMBER),
                });
            }
            Step::Urgency => {
                self.urgency = Some(match &*text.to_lowercase() {
                    "1" | "normal" => Urgency::Normal,
                    "2" | "high" => Urgency::High,
                    _ => return Err(NUMBER),
                });
            }
            Step::Title => self.title = words(text, MAX_TITLE)?,
            Step::Vendor => self.vendor = words(text, MAX_TITLE)?,
            Step::Reason => self.reason = words(text, MAX_TEXT)?,
            Step::Formats => self.formats = Some(words(text, MAX_FORMATS)?),
            Step::Link => self.link = Some(web_address(text)?),
            Step::Quantity => {
                let number = text.parse().ok().filter(|it| (1..=MAX_QUANTITY).contains(it));
                self.quantity = number.ok_or("Write a number from 1 to 10000.")?;
            }
            Step::UnitCost => self.unit_cents = read::money(text).ok_or(PRICE)?,
            Step::Extra => self.extra_cents = read::money(text).ok_or(PRICE)?,
            Step::Due => self.due = Some(read::day(text, today).ok_or(DAY)?),
            Step::Account => self.account = Some(choose(&self.accounts, text).ok_or(NUMBER)?),
            Step::Fund => self.fund = Some(choose(&self.funds, text).ok_or(NUMBER)?),
            Step::Event => self.event = Some(choose(&self.events, text).ok_or(NUMBER)?),
            Step::Receipts => {
                if text.to_lowercase() != "done" {
                    return Err("Send a file, or write `done`.");
                }
            }
        }
        Ok(())
    }

    /// `None` while an answer is missing.
    pub fn purchase(&self) -> Option<NewPurchase> {
        Some(NewPurchase {
            kind: self.payer?,
            title: self.title.clone(),
            vendor: self.vendor.clone(),
            item_url: self.link.clone(),
            quantity: self.quantity,
            unit_cost_cents: self.unit_cents,
            tax_ship_cents: self.extra_cents,
            expense_account_id: self.account.clone()?,
            fund_id: self.fund.clone()?,
            event_id: self.event.clone(),
            justification: self.reason.clone(),
            needed_by: self.due,
            submit: true,
        })
    }

    /// `None` while an answer is missing.
    pub fn design(&self) -> Option<NewDesign> {
        Some(NewDesign {
            title: self.title.clone(),
            kind: self.design?,
            brief: self.reason.clone(),
            formats: self.formats.clone(),
            due_date: self.due,
            urgency: self.urgency?,
            event_id: self.event.clone(),
        })
    }
}

fn words(text: &str, most: usize) -> Result<String, &'static str> {
    if text.is_empty() {
        return Err("Write it as text, please.");
    }
    // The dashboard counts as JavaScript does.
    if text.encode_utf16().count() > most {
        return Err("That is too long for the dashboard. Make it shorter.");
    }
    Ok(text.to_owned())
}

fn web_address(text: &str) -> Result<String, &'static str> {
    // Discord hides a link's preview when it is written like this.
    let text = text.trim_start_matches('<').trim_end_matches('>');
    let url = reqwest::Url::parse(text).ok().filter(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.as_str().len() <= MAX_LINK
    });
    url.map(Into::into).ok_or("Send a whole link that starts with `https`, or write `skip`.")
}

/// By its number or its name.
fn choose(choices: &[Choice], text: &str) -> Option<String> {
    let by_number = text.parse::<usize>().ok().and_then(|number| number.checked_sub(1));
    let found = by_number.and_then(|at| choices.get(at)).or_else(|| {
        let mut named = choices.iter().filter(|it| it.name.to_lowercase() == text.to_lowercase());
        named.next().filter(|_| named.next().is_none())
    });
    found.map(|choice| choice.id.clone())
}

/// Checks a request that didn't come from the questions, such as one that was edited. The same
/// rules.
pub fn check_purchase(new: &NewPurchase, today: Date) -> Result<(), &'static str> {
    words(new.title.trim(), MAX_TITLE)?;
    words(new.vendor.trim(), MAX_TITLE)?;
    words(new.justification.trim(), MAX_TEXT)?;
    if let Some(link) = &new.item_url {
        web_address(link)?;
    }
    let amounts = [new.unit_cost_cents, new.tax_ship_cents];
    let is_amount = |cents: &i64| *cents >= 0 && read::money(&read::dollars(*cents)).is_some();
    if !amounts.iter().all(is_amount) || !(1..=MAX_QUANTITY).contains(&new.quantity) {
        return Err("Dobby couldn't read the price or the number. Write a price like `12.50`.");
    }
    check_day(new.needed_by, today)
}

pub fn check_design(new: &NewDesign, today: Date) -> Result<(), &'static str> {
    words(new.title.trim(), MAX_TITLE)?;
    words(new.brief.trim(), MAX_TEXT)?;
    if let Some(formats) = &new.formats {
        words(formats.trim(), MAX_FORMATS)?;
    }
    check_day(new.due_date, today)
}

fn check_day(day: Option<Date>, today: Date) -> Result<(), &'static str> {
    if day.is_some_and(|day| day < today) {
        return Err("The day it is needed is over. Start again with `/request`.");
    }
    Ok(())
}

#[cfg(test)]
mod tests;
