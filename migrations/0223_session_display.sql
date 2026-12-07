ALTER TABLE browser_sessions
  ADD COLUMN display text NOT NULL DEFAULT 'auto'
    CHECK (display IN ('auto', 'wayland', 'screencast')),
  ADD COLUMN active_display text
    CHECK (active_display IS NULL OR active_display IN ('wayland', 'screencast'));

ALTER TABLE runners
  ADD COLUMN wland_available boolean
    GENERATED ALWAYS AS (coalesce(capabilities->>'wlandr', '') <> '') STORED;
