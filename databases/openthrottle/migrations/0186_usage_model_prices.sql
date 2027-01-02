-- The user's own prices and model mappings (plan 01a2d21c). Both apply when usage is read and never
-- touch `usage_entries`, so deleting a row here brings back the figures from before it.

-- USD per million tokens. One cache write rate covers the 5-minute and 1-hour writes. The upper bound
-- is the largest finite number: it refuses infinity, and NOT NULL refuses NaN (stored as NULL).
CREATE TABLE usage_model_prices (
    provider    TEXT    NOT NULL CHECK (provider <> ''),
    model       TEXT    NOT NULL CHECK (model <> ''),
    input       REAL    NOT NULL CHECK (input BETWEEN 0 AND 1.7976931348623157e308),
    output      REAL    NOT NULL CHECK (output BETWEEN 0 AND 1.7976931348623157e308),
    cache_read  REAL    NOT NULL CHECK (cache_read BETWEEN 0 AND 1.7976931348623157e308),
    cache_write REAL    NOT NULL CHECK (cache_write BETWEEN 0 AND 1.7976931348623157e308),
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (provider, model)
) STRICT, WITHOUT ROWID;

-- `model`'s calls count as `target`'s, of the same provider. One step only: the store refuses a target
-- that is itself mapped, and a model that is already a target.
CREATE TABLE usage_model_mappings (
    provider   TEXT    NOT NULL CHECK (provider <> ''),
    model      TEXT    NOT NULL CHECK (model <> ''),
    target     TEXT    NOT NULL CHECK (target <> '' AND target <> model),
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (provider, model)
) STRICT, WITHOUT ROWID;
