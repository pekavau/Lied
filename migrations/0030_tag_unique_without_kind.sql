-- Two live tags could share a name when neither had a kind (#129): the unique
-- index of 0015 covers (organization_id, name, kind), and Postgres treats
-- NULLs as distinct. The new index compares `coalesce(kind, '')`, so a
-- missing kind equals another missing one, and also an empty string, which
-- `/v1` can store and which reads the same.
--
-- Existing duplicates are merged first. The oldest tag of a group stays (the
-- lower id on a tie) and is attached to every arrangement one of the others
-- was on. The others are soft-deleted, not removed: their own links stay as
-- they were, like those of any deleted tag, and an audit row names the tag
-- each was merged into.
CREATE TEMP TABLE tag_merge ON COMMIT DROP AS
SELECT id, keeper_id, organization_id, name, kind
FROM (
    SELECT id, organization_id, name, kind,
           first_value(id) OVER (
               PARTITION BY organization_id, name, coalesce(kind, '')
               ORDER BY created_at, id
           ) AS keeper_id
    FROM tag
    WHERE deleted_at IS NULL
) live
WHERE id <> keeper_id;

INSERT INTO arrangement_tag (id, arrangement_id, tag_id)
SELECT gen_random_uuid(), arrangement_id, keeper_id
FROM (
    SELECT DISTINCT link.arrangement_id, m.keeper_id
    FROM tag_merge m
    JOIN arrangement_tag link ON link.tag_id = m.id
) wanted
ON CONFLICT (arrangement_id, tag_id) DO NOTHING;

UPDATE tag
SET deleted_at = now(), updated_at = now()
WHERE id IN (SELECT id FROM tag_merge);

INSERT INTO audit_log (id, org_id, action, target_kind, target_id, payload)
SELECT gen_random_uuid(), organization_id, 'tag.soft_delete', 'tag', id,
       jsonb_build_object('name', name, 'kind', kind, 'mergedInto', keeper_id)
FROM tag_merge;

DROP INDEX tag_organization_id_name_kind_key;
CREATE UNIQUE INDEX tag_organization_id_name_kind_key
    ON tag (organization_id, name, coalesce(kind, ''))
    WHERE deleted_at IS NULL;
