-- no-transaction
-- Replaced by jobs_queue_open and jobs_queue_live, which the claim reads.
DROP INDEX CONCURRENTLY jobs_queue_rank;
