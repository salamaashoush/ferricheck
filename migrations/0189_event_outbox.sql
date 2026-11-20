-- Events written inside a transaction and notified a moment after it
-- commits, many to one NOTIFY transaction. A transaction that notifies
-- holds a lock every notifying transaction takes, through its commit and
-- WAL flush, so a NOTIFY in each run's recording let runs be recorded
-- only one at a time.
CREATE TABLE event_outbox (
  id      bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  payload text NOT NULL
);
