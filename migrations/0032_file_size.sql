-- The size of a file's content in bytes (#146), written once its bytes are
-- stored completely. A file's row is live before that, while the object at its
-- key is missing or still the replaced file's; an app that syncs must be able
-- to tell, or it keeps the old content under the new id.
--
-- NULL: not (known to be) stored completely. The server looks for such files
-- every few minutes and asks the store, which also covers all rows written
-- before this migration; hence the index.
ALTER TABLE file ADD COLUMN size bigint CHECK (size > 0);
CREATE INDEX file_without_size_idx ON file (id) WHERE size IS NULL AND deleted_at IS NULL;
