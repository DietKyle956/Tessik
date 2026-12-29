-- TES-84: store-only model role and provider context on each cut-off row so
-- recovery can re-pin the failed turn's role assignment without scanning
-- Sessions (ADR 0005). Nullable: rows opened before this migration keep NULL.
-- The role CHECK spans the full model-role vocabulary. The provider CHECK
-- covers chat providers only: local_jev is the non-chat Sub-Mind endpoint and
-- must never appear in the Record or its persisted schema text; the hub
-- key-absence sweep rejects any occurrence inside hub.db bytes. Typed contract
-- enums guard the store boundary and these CHECK constraints guard direct SQL.
ALTER TABLE turn_cutoffs ADD COLUMN role TEXT NULL CHECK (
    role IS NULL OR role IN ('mind', 'drone', 'special_circumstances', 'sub_mind')
);
ALTER TABLE turn_cutoffs ADD COLUMN provider TEXT NULL CHECK (
    provider IS NULL OR provider IN ('deepseek', 'zai')
);