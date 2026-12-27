//! What to call channels, so that two with the same name can be told apart.

use dobby_core::{ids::ChannelId, ports::discord::ChannelInfo};

/// The server's channels by category and name.
#[derive(Default)]
pub struct Channels(Vec<(ChannelId, String)>);

impl Channels {
    pub fn new(channels: Vec<ChannelInfo>) -> Self {
        let mut all: Vec<(ChannelId, String)> = channels
            .into_iter()
            .map(|channel| {
                let name = channel.name.into_exposed();
                let name = match channel.category {
                    Some(category) => format!("{} / #{name}", category.into_exposed()),
                    None => format!("#{name}"),
                };
                (channel.id, name)
            })
            .collect();
        // Those without a category come first, as in Discord.
        all.sort_by_cached_key(|(id, name)| (!name.starts_with('#'), name.to_lowercase(), *id));
        let names: Vec<String> = all.iter().map(|(_, name)| name.clone()).collect();
        for (id, name) in &mut all {
            if names.iter().filter(|other| *other == name).count() > 1 {
                *name = format!("{name} ({id})");
            }
        }
        Self(all)
    }

    pub fn ids(&self) -> impl Iterator<Item = ChannelId> {
        self.0.iter().map(|(id, _)| *id)
    }

    pub fn has(&self, channel: ChannelId) -> bool {
        self.ids().any(|id| id == channel)
    }

    /// The name, or the ID of a channel that Discord doesn't show.
    pub fn name(&self, channel: ChannelId) -> String {
        let known = self.0.iter().find(|(id, _)| *id == channel);
        known.map_or_else(|| format!("Channel {channel}"), |(_, name)| name.clone())
    }

    pub fn names<'a>(&self, channels: impl IntoIterator<Item = &'a ChannelId>) -> String {
        let names: Vec<_> = channels.into_iter().map(|channel| self.name(*channel)).collect();
        names.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_with_the_same_name_can_be_told_apart() {
        let channel = |id, name: &str, category: Option<&str>| ChannelInfo {
            id: ChannelId::new(id),
            name: name.into(),
            category: category.map(Into::into),
        };
        let channels = Channels::new(vec![
            channel(1, "general", Some("Officers")),
            channel(2, "general", Some("Club")),
            channel(3, "twice", Some("Club")),
            channel(4, "twice", Some("Club")),
            channel(5, "rules", None),
        ]);
        let shown: Vec<_> = channels.ids().map(|id| channels.name(id)).collect();
        assert_eq!(
            shown,
            [
                "#rules",
                "Club / #general",
                "Club / #twice (3)",
                "Club / #twice (4)",
                "Officers / #general"
            ]
        );
        assert_eq!(channels.name(ChannelId::new(9)), "Channel 9");
    }
}
