-- The colour theme a person chose for the web app. 'system' follows the
-- browser's preference; kept on the account so it follows them between
-- browsers and devices.
ALTER TABLE users ADD COLUMN theme text NOT NULL DEFAULT 'system'
  CHECK (theme IN ('system', 'light', 'dark'));
