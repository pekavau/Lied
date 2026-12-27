-- Which object version holds a file's bytes (#117). The storage key is
-- derived from arrangement, voice, name and type, so a file and the ones it
-- replaced share one key; bucket versioning (#59) keeps their contents apart,
-- and this column says which content belongs to which row. That is what makes
-- an older version listable and restorable.
--
-- NULL: not known. Rows written before this migration have none until they
-- are replaced or deleted, when the version then at the key is recorded; and a store
-- without versioning reports none.
ALTER TABLE file ADD COLUMN storage_version_id text;
