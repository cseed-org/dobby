//! The conversation with the person at the keyboard.

use dobby_core::{Error, ErrorKind, Result, SecretString};
use std::io::{BufRead, Write};

const ASKING: &str = "asking for a value";

pub struct Console<'a> {
    input: &'a mut (dyn BufRead + Send),
    output: &'a mut (dyn Write + Send),
    /// Reads secrets from the terminal without showing them. Without a terminal there is nothing to
    /// hide from.
    is_terminal: bool,
}

impl<'a> Console<'a> {
    pub fn new(
        input: &'a mut (dyn BufRead + Send),
        output: &'a mut (dyn Write + Send),
        is_terminal: bool,
    ) -> Self {
        Self { input, output, is_terminal }
    }

    pub fn say(&mut self, text: &str) -> Result<()> {
        writeln!(self.output, "{text}").map_err(failed)
    }

    /// The answer without the spaces around it. Empty when they only pressed Enter.
    pub fn ask(&mut self, question: &str) -> Result<String> {
        self.prompt(question)?;
        let mut line = String::new();
        if self.input.read_line(&mut line).map_err(failed)? == 0 {
            return Err(nobody());
        }
        Ok(line.trim().to_owned())
    }

    pub fn ask_secret(&mut self, question: &str) -> Result<SecretString> {
        if !self.is_terminal {
            return self.ask(question).map(SecretString::from);
        }
        self.prompt(&format!("{question} (what you paste stays hidden)"))?;
        let text = rpassword::read_password().map_err(|_| nobody())?;
        Ok(SecretString::from(text.trim()))
    }

    /// Whatever is not clearly yes is no.
    pub fn agree(&mut self, question: &str) -> Result<bool> {
        let answer = self.ask(&format!("{question} [y/N]"))?;
        Ok(matches!(&*answer.to_lowercase(), "y" | "yes"))
    }

    /// For what is nearly always right: Enter is yes.
    pub fn confirm(&mut self, question: &str) -> Result<bool> {
        let answer = self.ask(&format!("{question} [Y/n]"))?;
        Ok(matches!(&*answer.to_lowercase(), "" | "y" | "yes"))
    }

    /// The index of what they chose, or `None` for Enter if that is allowed.
    pub fn choose(
        &mut self,
        question: &str,
        among: &[String],
        may_skip: bool,
    ) -> Result<Option<usize>> {
        for (index, option) in among.iter().enumerate() {
            self.say(&format!("  {}. {option}", index + 1))?;
        }
        loop {
            let answer = self.ask(question)?;
            if answer.is_empty() && may_skip {
                return Ok(None);
            }
            match answer.parse::<usize>() {
                Ok(number) if (1..=among.len()).contains(&number) => return Ok(Some(number - 1)),
                _ => self.say(&format!("Type a number from 1 to {}.", among.len()))?,
            }
        }
    }

    fn prompt(&mut self, question: &str) -> Result<()> {
        write!(self.output, "{question}: ").and_then(|()| self.output.flush()).map_err(failed)
    }
}

fn failed(error: std::io::Error) -> Error {
    Error::internal(ASKING).caused_by(error)
}

fn nobody() -> Error {
    Error::new(ErrorKind::InvalidInput, ASKING).told(
        "Setup needs someone at the keyboard. In a terminal, run: docker compose run --rm dobby setup",
    )
}
