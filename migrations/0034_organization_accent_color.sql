-- The colour of the reader app for this org's members (#168), as `#rrggbb` in
-- lowercase; NULL is Lied's own. The owner sets it, and a musician can choose
-- another one on their device.
ALTER TABLE organization
    ADD COLUMN accent_color text
        CHECK (accent_color ~ '^#[0-9a-f]{6}$');
