use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    ids::{ChannelId, RoleId, UserId},
    output::Message,
    ports::discord::{
        Attachment, ChannelInfo, ChannelPlace, Destination, Discord, Member, MessageRange,
        MessageRef, PostedMessage, RoleInfo, ThreadInfo,
    },
    visibility::VisibleChannels,
};
use jiff::Timestamp;
use std::collections::BTreeSet;

/// Every call says that Discord is not set up.
pub struct NotBuilt;

const DISCORD: Error = Error::new(ErrorKind::NotConfigured, "using Discord");

#[async_trait]
impl Discord for NotBuilt {
    async fn send(&self, _: Destination, _: &Message) -> Result<MessageRef> {
        Err(DISCORD)
    }
    async fn edit(&self, _: MessageRef, _: &Message) -> Result<()> {
        Err(DISCORD)
    }
    async fn member(&self, _: UserId) -> Result<Option<Member>> {
        Err(DISCORD)
    }
    async fn visible_channels(&self, _: UserId, _: &[ChannelPlace]) -> Result<VisibleChannels> {
        Err(DISCORD)
    }
    async fn visible_to_all_of(&self, _: ChannelId, _: &[ChannelPlace]) -> Result<VisibleChannels> {
        Err(DISCORD)
    }
    async fn seen_only_by(&self, _: ChannelId, _: &BTreeSet<RoleId>) -> Result<bool> {
        Err(DISCORD)
    }
    async fn roles_can_read(&self, _: ChannelId, _: &BTreeSet<RoleId>) -> Result<bool> {
        Err(DISCORD)
    }
    async fn can_write(&self, _: ChannelId) -> Result<bool> {
        Err(DISCORD)
    }
    async fn message(&self, _: MessageRef) -> Result<Option<PostedMessage>> {
        Err(DISCORD)
    }
    async fn messages(&self, _: ChannelId, _: MessageRange) -> Result<Vec<PostedMessage>> {
        Err(DISCORD)
    }
    async fn download(&self, _: &Attachment, _: u64) -> Result<Vec<u8>> {
        Err(DISCORD)
    }
    async fn channels(&self) -> Result<Vec<ChannelInfo>> {
        Err(DISCORD)
    }
    async fn threads(&self, _: ChannelId, _: Timestamp) -> Result<Vec<ThreadInfo>> {
        Err(DISCORD)
    }
    async fn roles(&self) -> Result<Vec<RoleInfo>> {
        Err(DISCORD)
    }
    async fn create_thread(&self, _: ChannelId, _: &str) -> Result<ChannelId> {
        Err(DISCORD)
    }
    async fn thread_on(&self, _: MessageRef, _: &str) -> Result<ChannelId> {
        Err(DISCORD)
    }
    async fn archive_thread(&self, _: ChannelId) -> Result<()> {
        Err(DISCORD)
    }
}
