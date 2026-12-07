ALTER TABLE browser_sessions
  ADD COLUMN color_scheme text,
  ADD COLUMN locale text,
  ADD COLUMN timezone text,
  ADD COLUMN geolocation jsonb;
