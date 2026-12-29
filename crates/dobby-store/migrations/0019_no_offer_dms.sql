-- Dobby no longer sends a DM about an offered task. What an earlier version planned must not run any more, and
-- `task_offers.sent_at` and `task_people.asked_at` are not used now.
DELETE FROM jobs WHERE name = 'task_offers';
UPDATE task_offers SET sent_at = NULL;
UPDATE task_people SET asked_at = NULL;
