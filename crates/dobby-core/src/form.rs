//! Forms that Discord shows in front of everything else, and what people send back with them.

use crate::{
    Error, ErrorKind, Result, Sensitive,
    output::{ButtonId, shorten},
    ports::discord::Attachment,
};
use std::fmt;

const MAX_TITLE_CHARS: usize = 45;
const MAX_FIELDS: usize = 5;
/// Discord takes no longer text in one field.
pub const MAX_FIELD_CHARS: usize = 4000;

/// `Debug` hides what is filled in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Form {
    /// Says who handles it, as a button's ID does.
    pub id: ButtonId,
    pub title: String,
    fields: Vec<Field>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    /// To find the answer by. Unique in its form.
    pub name: &'static str,
    pub label: String,
    pub kind: FieldKind,
    pub required: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldKind {
    /// One line, filled in with this.
    Line(Sensitive),
    /// Several lines, filled in with this.
    Text(Sensitive),
    /// One file.
    File,
}

impl Field {
    pub fn new(name: &'static str, label: &str, kind: FieldKind) -> Self {
        Self { name, label: shorten(label, MAX_TITLE_CHARS), kind, required: true }
    }

    #[must_use]
    pub fn optional(self) -> Self {
        Self { required: false, ..self }
    }
}

impl Form {
    /// One to five fields. Text that is too long for a field is refused, never cut.
    pub fn new(id: ButtonId, title: &str, fields: Vec<Field>) -> Result<Self> {
        let is_repeated = |(at, field): (usize, &Field)| {
            fields[..at].iter().any(|earlier| earlier.name == field.name)
        };
        if fields.is_empty() || fields.len() > MAX_FIELDS {
            return Err(Error::internal("making a form: it needs one to five fields"));
        }
        if fields.iter().enumerate().any(is_repeated) {
            return Err(Error::internal("making a form: a field's name is used twice"));
        }
        let is_too_long = |field: &Field| match &field.kind {
            FieldKind::Line(text) | FieldKind::Text(text) => {
                text.expose().chars().count() > MAX_FIELD_CHARS
            }
            FieldKind::File => false,
        };
        if fields.iter().any(is_too_long) {
            return Err(Error::new(ErrorKind::InvalidInput, "making a form")
                .told("That is too long to edit here. Skip it and ask again."));
        }
        Ok(Self { id, title: shorten(title, MAX_TITLE_CHARS), fields })
    }

    pub fn fields(&self) -> &[Field] {
        &self.fields
    }
}

/// What someone sent with a form. `Debug` hides it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Answers(Vec<(String, AnswerValue)>);

#[derive(Clone, PartialEq, Eq)]
pub enum AnswerValue {
    Text(String),
    Files(Vec<Attachment>),
}

impl Answers {
    pub fn new(answers: impl IntoIterator<Item = (String, AnswerValue)>) -> Self {
        Self(answers.into_iter().collect())
    }

    /// `None` if the field was left empty.
    pub fn text(&self, name: &str) -> Option<&str> {
        self.0.iter().find_map(|(known, value)| match value {
            AnswerValue::Text(text) if known == name && !text.trim().is_empty() => Some(&**text),
            _ => None,
        })
    }

    pub fn file(&self, name: &str) -> Option<&Attachment> {
        self.0.iter().find_map(|(known, value)| match value {
            AnswerValue::Files(files) if known == name => files.first(),
            _ => None,
        })
    }
}

impl fmt::Debug for Answers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Answers").field("fields", &self.0.len()).finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(name: &'static str, text: &str) -> Field {
        Field::new(name, "A label", FieldKind::Line(text.into()))
    }

    fn form(fields: Vec<Field>) -> Result<Form> {
        Form::new(ButtonId::new("tasks", "edit", "4").unwrap(), "Edit", fields)
    }

    #[test]
    fn a_form_that_discord_would_refuse_cannot_be_made() {
        let names = ["a", "b", "c", "d", "e", "f"];
        let fields = |count: usize| names[..count].iter().map(|name| line(name, "")).collect();
        assert!(form(fields(0)).is_err() && form(fields(6)).is_err());
        assert_eq!(form(fields(5)).unwrap().fields().len(), 5);
        assert!(form(vec![line("a", ""), line("a", "")]).is_err());
        let long = form(vec![line("a", &"é".repeat(MAX_FIELD_CHARS + 1))]).unwrap_err();
        assert!(long.user_text().contains("too long to edit"));
        assert!(form(vec![line("a", &"é".repeat(MAX_FIELD_CHARS))]).is_ok());
    }

    #[test]
    fn answers_are_found_by_name_and_stay_hidden() {
        let file = Attachment {
            name: "receipt.pdf".into(),
            url: "https://files.example/1".into(),
            content_type: None,
            bytes: 4,
        };
        let answers = Answers::new([
            ("title".into(), AnswerValue::Text("private words".into())),
            ("empty".into(), AnswerValue::Text(" ".into())),
            ("receipt".into(), AnswerValue::Files(vec![file.clone()])),
        ]);
        assert_eq!(answers.text("title"), Some("private words"));
        assert_eq!((answers.text("empty"), answers.text("receipt")), (None, None));
        assert_eq!((answers.file("receipt"), answers.file("title")), (Some(&file), None));
        assert!(!format!("{answers:?} {:?}", line("a", "private")).contains("private"));
    }
}
