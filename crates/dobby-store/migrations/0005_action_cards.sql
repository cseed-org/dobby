-- Where an action's card is, when the action ended, and when its requester was told so.
ALTER TABLE pending_actions ADD COLUMN card_channel_id INTEGER;
ALTER TABLE pending_actions ADD COLUMN card_message_id INTEGER;
ALTER TABLE pending_actions ADD COLUMN ended_at INTEGER;
ALTER TABLE pending_actions ADD COLUMN told_at INTEGER;
CREATE INDEX pending_actions_by_end ON pending_actions (ended_at);
