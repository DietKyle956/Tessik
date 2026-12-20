-- Card evidence is optional typed JSON state that revises with the Card and
-- freezes on answer or withdraw (ADR 0006).
ALTER TABLE cards ADD COLUMN evidence_json TEXT CHECK (
    evidence_json IS NULL OR (
        json_valid(evidence_json) AND json_type(evidence_json) = 'object'
    )
);

-- Answered and withdrawn cards freeze; only read state stays mutable.
DROP TRIGGER cards_terminal_freeze;
CREATE TRIGGER cards_terminal_freeze
BEFORE UPDATE ON cards
WHEN OLD.status IN ('answered', 'withdrawn')
    AND (
        NEW.id IS NOT OLD.id
        OR NEW.project_id IS NOT OLD.project_id
        OR NEW.task_id IS NOT OLD.task_id
        OR NEW.drone_id IS NOT OLD.drone_id
        OR NEW.session_id IS NOT OLD.session_id
        OR NEW.author IS NOT OLD.author
        OR NEW.title IS NOT OLD.title
        OR NEW.status IS NOT OLD.status
        OR NEW.current_revision_id IS NOT OLD.current_revision_id
        OR NEW.actions_json IS NOT OLD.actions_json
        OR NEW.evidence_json IS NOT OLD.evidence_json
        OR NEW.answered_at IS NOT OLD.answered_at
        OR NEW.withdrawn_at IS NOT OLD.withdrawn_at
        OR NEW.created_at IS NOT OLD.created_at
        OR NEW.updated_at IS NOT OLD.updated_at
    )
BEGIN
    SELECT RAISE(ABORT, 'answered or withdrawn cards are immutable');
END;
