-- The names the architecture notes and the claim's plans use.
ALTER INDEX jobs_queue_open_shaped RENAME TO jobs_queue_open;
ALTER INDEX jobs_queue_live_shaped RENAME TO jobs_queue_live;
ALTER INDEX jobs_queue_aging_shaped RENAME TO jobs_queue_aging;
