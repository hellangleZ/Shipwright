-- The original table and the empty space keep existing indexes readable during a rolling update.
CREATE TABLE embedding_indexes (
    project_id BIGINT NOT NULL,
    space TEXT NOT NULL CHECK (space <> ''),
    version TEXT NOT NULL,
    indexed_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, space)
);
CREATE VIEW code_index_heads AS
    SELECT project_id, ''::TEXT AS space, version FROM code_indexes
    UNION ALL
    SELECT project_id, space, version FROM embedding_indexes;
ALTER TABLE retired_indexes ADD COLUMN space TEXT NOT NULL DEFAULT '';
