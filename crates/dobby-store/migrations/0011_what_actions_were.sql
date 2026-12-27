-- Which tool an action used, by a name from the program's own list. NULL for everything else, and for
-- actions from before this column.
ALTER TABLE audit_log ADD COLUMN tool TEXT;

-- The officer who rejected it, if that wasn't the requester.
ALTER TABLE pending_actions ADD COLUMN rejected_by INTEGER;
