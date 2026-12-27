//! The address of Dobby's own page: one that the person has, or a Cloudflare Tunnel that runs beside Dobby.

use super::{Existing, Setup, live};
use crate::config::TUNNEL_TOKEN;
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use dobby_core::{ExposeSecret, Result, SecretString};

const TUNNEL: &str = "tunnel";

impl Setup<'_, '_> {
    pub(super) async fn page(&mut self) -> Result<()> {
        self.console.say(
            "Dobby has a page for its settings and for recording meetings. It needs an HTTPS address, \
             best a subdomain next to the dashboard's. If the dashboard's tunnel runs on this machine, \
             use that one: docs/install.md shows how. If there is none, Dobby can run one itself.\n\
             Without an address, Dobby answers, but remembers no channel.",
        )?;
        match self.existing(self.config.site.url.is_some())? {
            Existing::Change => {}
            Existing::Keep => return self.console.say("Nothing was changed."),
            Existing::Remove => {
                self.remove(TUNNEL_TOKEN)?;
                self.save(&[], &[("site", "url", None)])?;
                return self.console.say("Removed.");
            }
        }
        loop {
            let question = "Its address, tunnel for a Cloudflare Tunnel, or Enter for later";
            let answer = self.console.ask(question)?;
            if answer.is_empty() {
                return self.console.say("Nothing was changed.");
            }
            if answer.eq_ignore_ascii_case(TUNNEL) {
                return self.tunnel().await;
            }
            match live::address(&answer, false) {
                Ok(address) => {
                    // Someone else's tunnel or proxy leads there now.
                    self.remove(TUNNEL_TOKEN)?;
                    self.save(&[], &[("site", "url", Some(&address))])?;
                    return self.console.say("Saved. doctor checks it once Dobby runs.");
                }
                Err(why) => self.console.say(why)?,
            }
        }
    }

    async fn tunnel(&mut self) -> Result<()> {
        self.console.say(
            "Make a tunnel of its own for Dobby. Never use the command of the dashboard's tunnel: \
             Cloudflare would then send some of the dashboard's visitors here, where they get an \
             error.\n  \
             1. Open https://dash.cloudflare.com, then Networking > Tunnels.\n  \
             2. Press Create a tunnel, name it dobby, and press Create Tunnel.\n  \
             3. Cloudflare shows a command to install it. Don't run it: copy it. The token is in it.",
        )?;
        let Some(token) = self.tunnel_token()? else {
            return self.console.say("Nothing was changed.");
        };
        self.console.say(
            "Now its address, in the same tunnel:\n  \
             1. On the Routes tab, press Add route, then Published application.\n  \
             2. Choose a subdomain and the dashboard's domain. As the Service URL, enter \
             http://dobby:8080\n  \
             3. Don't put Cloudflare Access in front of it.",
        )?;
        let address = self.address("The address you chose there", false)?;
        self.save(&[(TUNNEL_TOKEN, &token)], &[("site", "url", Some(&address))])?;
        match self.live.page(&address).await {
            Ok(()) => self.console.say("Works: Dobby's page answers there."),
            Err(problem) if problem.refused => {
                self.console.say("Saved, but something is in the way:")?;
                self.tell(&problem)
            }
            Err(_) => self.console.say(
                "Saved. It can't answer before the tunnel runs, which starts with Dobby. Then doctor \
                 checks it from outside.",
            ),
        }
    }

    /// `None` when they gave none.
    fn tunnel_token(&mut self) -> Result<Option<SecretString>> {
        let old = self.config.secrets.get(TUNNEL_TOKEN).cloned();
        let enter = if old.is_some() { "keep the one it has" } else { "go back" };
        loop {
            let question = format!("That command or its token, or press Enter to {enter}");
            let copied = self.console.ask_secret(&question)?;
            if copied.expose_secret().is_empty() {
                return Ok(old);
            }
            if let Some(token) = token_in(copied.expose_secret()) {
                return Ok(Some(SecretString::from(token)));
            }
            self.console.say("There is no token in that. Copy the whole command.")?;
        }
    }
}

/// Cloudflare's commands all end with it. It is JSON in Base64, with the account, the tunnel and its
/// secret: `cloudflared` refuses anything else, but only once it runs.
fn token_in(copied: &str) -> Option<&str> {
    let last = copied.split_whitespace().last()?;
    let token: serde_json::Value = serde_json::from_slice(&BASE64.decode(last).ok()?).ok()?;
    ["a", "t", "s"].iter().all(|part| token[part].is_string()).then_some(last)
}

/// A token of the right form that opens nothing.
#[cfg(test)]
pub fn synthetic_token() -> String {
    BASE64.encode(r#"{"a":"synthetic-account","t":"synthetic-tunnel","s":"c3ludGhldGlj"}"#)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_is_found_in_what_people_copy() {
        let token = synthetic_token();
        for copied in [
            token.clone(),
            format!("sudo cloudflared service install {token}"),
            format!(
                "docker run cloudflare/cloudflared:latest tunnel --no-autoupdate run --token {token} "
            ),
        ] {
            assert_eq!(token_in(&copied), Some(&*token));
        }
        for copied in [
            "",
            "sudo cloudflared service install",
            "https://dash.cloudflare.com/example/tunnels/of/the/club",
            // Such as another token of Cloudflare's, and half a one.
            &"synthetic0".repeat(4),
            &token[..token.len() - 8],
            &BASE64.encode(r#"{"a":"synthetic-account"}"#),
        ] {
            assert_eq!(token_in(copied), None, "{copied}");
        }
    }
}
