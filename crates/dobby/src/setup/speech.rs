//! The speech model, which only those need who record meetings.

use super::Setup;
use crate::{disk, speech};
use dobby_core::Result;

impl Setup<'_, '_> {
    pub(super) async fn speech(&mut self) -> Result<()> {
        let data_dir = self.config.data_dir.clone();
        if speech::is_installed(&data_dir) {
            let question = "The speech model is installed. Remove it, so that nobody can record?";
            if !self.console.agree(question)? {
                return self.console.say("Nothing was changed.");
            }
            speech::remove(&data_dir)?;
            return self.console.say("Removed. What was recorded before stays.");
        }
        self.console.say(
            "On Dobby's page, officers can record a meeting in person, in English. This computer then turns \
             the speech into text, and needs a speech model for it: a download of 480 MB, which takes 660 MB \
             of disk, and 1.2 GB while it installs. While someone records, it uses about 1.3 GB of memory.\n\
             The model is Parakeet TDT 0.6B v2 by NVIDIA, converted by the sherpa-onnx project. Its license \
             is CC BY 4.0: https://creativecommons.org/licenses/by/4.0/\n\
             Without it, everything else works.",
        )?;
        if !self.console.agree("Record meetings in person?")? {
            // Also what is left of a download that broke off.
            speech::remove(&data_dir)?;
            return self.console.say("No speech model, then. For later: ./dobby setup speech");
        }
        let console = &mut *self.console;
        self.model.install(&data_dir, disk::free, &mut |text| console.say(text)).await?;
        self.console.say("Installed. Officers can record once Dobby was restarted.")
    }
}
