-- How many files an action's card showed. It runs only while the card still has them all.
ALTER TABLE pending_actions ADD COLUMN files INTEGER NOT NULL DEFAULT 0;
