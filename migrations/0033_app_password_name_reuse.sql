-- A revoked app password no longer keeps its name (#150): only the active ones
-- of a user need distinct names, which tell their devices apart.
DROP INDEX app_password_user_id_name_key;
CREATE UNIQUE INDEX app_password_user_id_name_key ON app_password (user_id, name)
    WHERE revoked_at IS NULL;
