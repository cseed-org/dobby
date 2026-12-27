//! How often the model may be asked for meeting notes in a day. Apart from summaries, which would otherwise use
//! up what the notes need. The docs name the same number (tested).

use crate::{App, memory::budget::day};
use dobby_core::{Error, ErrorKind, Result};

pub const PER_DAY: u32 = 100;

/// For right before each request. An error if there is none left today.
pub async fn count(app: &App) -> Result<()> {
    let requests = app.services.store.meetings();
    if requests.count_request(day(app).await?, PER_DAY).await? {
        Ok(())
    } else {
        Err(Error::new(ErrorKind::RateLimited, "writing meeting notes: the day's limit is reached"))
    }
}

#[cfg(test)]
mod tests {
    use super::PER_DAY;

    #[test]
    fn the_docs_name_the_same_number() {
        let docs = include_str!("../../../../docs/configuration.md");
        let line = format!("For meeting notes, Dobby asks the model at most {PER_DAY} times a day");
        assert!(docs.contains(&line), "{line}");
    }
}
