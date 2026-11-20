-- Calendar feeds by where they were made -------------------------------------

SET LOCAL lock_timeout = '5s';

-- Where a calendar feed's URL was made from: the feed serves an
-- organization with a network allowlist only if the list admits that
-- address. Calendar servers read the feed from anywhere, so its own
-- requests are judged by nothing else.
ALTER TABLE calendar_tokens ADD COLUMN minted_from inet;
