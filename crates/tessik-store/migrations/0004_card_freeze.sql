-- Terminal Cards freeze: no new immutable revisions or resolutions may be
-- inserted once a Card is answered or withdrawn. Existing revision/resolution
-- immutability triggers and cards_terminal_freeze remain in force.
CREATE TRIGGER card_revisions_terminal_insert_freeze
BEFORE INSERT ON card_revisions
WHEN (
    SELECT status FROM cards WHERE id = NEW.card_id
) IN ('answered', 'withdrawn')
BEGIN
    SELECT RAISE(ABORT, 'answered or withdrawn cards cannot receive revisions');
END;

CREATE TRIGGER card_resolutions_terminal_insert_freeze
BEFORE INSERT ON card_resolutions
WHEN (
    SELECT status FROM cards WHERE id = NEW.card_id
) IN ('answered', 'withdrawn')
BEGIN
    SELECT RAISE(ABORT, 'answered or withdrawn cards cannot receive resolutions');
END;
