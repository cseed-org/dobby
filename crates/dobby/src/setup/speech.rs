//! The speech model, which only those need who record meetings.

use super::Setup;
use crate::{
    disk,
    doctor::swap,
    speech::{self, Found},
};
use dobby_core::Result;

impl Setup<'_, '_> {
    pub(super) async fn speech(&mut self) -> Result<()> {
        let data_dir = self.config.data_dir.clone();
        if speech::is_installed(&data_dir) {
            self.console.say("Reading the speech model that is here…")?;
        }
        let found = self.model.look(&data_dir, true);
        let question = match found {
            Found::Right => {
                return self.remove_speech("The speech model is installed. Remove it");
            }
            Found::Nothing => "Record meetings in person?",
            Found::Unfinished => {
                self.console.say("A part of the speech model is here already.")?;
                "Get the rest, to record meetings in person?"
            }
            Found::Earlier => {
                self.console.say(
                    "The speech model that is here works, but this Dobby was made for another one. The \
                     earlier one stays until the new one is there.",
                )?;
                "Get the new one?"
            }
            Found::Damaged(file) => {
                self.console.say(&format!("The speech model's file {file} is damaged."))?;
                "Get the speech model again?"
            }
        };
        self.console.say(
            "On Dobby's page, officers can record a meeting in person, in English. This computer then turns \
             the speech into text, and needs a speech model for it: a download of 480 MB, which takes 660 MB \
             of disk, and 1.2 GB while it installs. While someone records, it uses about 1.3 GB of memory.\n\
             The model is Parakeet TDT 0.6B v2 by NVIDIA, converted by the sherpa-onnx project. Its license \
             is CC BY 4.0: https://creativecommons.org/licenses/by/4.0/\n\
             Without it, everything else works.",
        )?;
        if let Some(problem) = (self.swap)().problem() {
            self.console.say(&format!(
                "\nNobody can record here yet: {problem}. The model alone doesn't change that. Fix: {}\n",
                swap::FIX
            ))?;
        }
        if !self.console.agree(question)? {
            if found == Found::Nothing {
                return self.console.say("No speech model, then. For later: ./dobby setup speech");
            }
            return self.remove_speech("Remove what is here of it");
        }
        let console = &mut *self.console;
        self.model.install(&data_dir, disk::free, &mut |text| console.say(text)).await?;
        self.console.say("Installed. Officers can record once Dobby was restarted.")
    }

    fn remove_speech(&mut self, what: &str) -> Result<()> {
        if !self.console.agree(&format!("{what}, so that nobody can record?"))? {
            return self.console.say("Nothing was changed.");
        }
        speech::remove(&self.config.data_dir)?;
        self.console.say("Removed. What was recorded before stays.")
    }
}
