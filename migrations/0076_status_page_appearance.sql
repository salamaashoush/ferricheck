-- How a status page looks and where it answers. A custom domain answers
-- only once its DNS is verified to point here, and changing the domain
-- clears that. The logo is stored with the page: it is small, and serving
-- it ourselves keeps readers' browsers off third-party hosts.
ALTER TABLE status_pages
  ADD COLUMN domain_verified_at timestamptz,
  ADD COLUMN logo bytea CHECK (octet_length(logo) <= 524288),
  ADD COLUMN logo_type text CHECK (logo_type IN ('image/png', 'image/jpeg', 'image/webp', 'image/svg+xml')),
  ADD COLUMN logo_updated_at timestamptz,
  ADD COLUMN accent text CHECK (accent ~ '^#[0-9a-f]{6}$'),
  ADD COLUMN timezone text NOT NULL DEFAULT 'UTC',
  ADD CONSTRAINT status_pages_domain_verified CHECK (domain_verified_at IS NULL OR custom_domain IS NOT NULL),
  ADD CONSTRAINT status_pages_logo CHECK ((logo IS NULL) = (logo_type IS NULL) AND (logo IS NULL) = (logo_updated_at IS NULL));
