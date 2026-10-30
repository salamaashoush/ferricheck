-- What browser check scripts record with check.metric, per hour, check,
-- location and name, so a metric's history is read without the runs.
CREATE TABLE check_metrics_hourly (
  check_id    uuid NOT NULL REFERENCES checks(id) ON DELETE CASCADE,
  location_id uuid NOT NULL REFERENCES locations(id) ON DELETE CASCADE,
  hour        timestamptz NOT NULL,
  name        text NOT NULL,
  -- The unit last recorded with the name.
  unit        text,
  samples     integer NOT NULL,
  total       double precision NOT NULL,
  minimum     double precision NOT NULL,
  maximum     double precision NOT NULL,
  PRIMARY KEY (check_id, name, hour, location_id)
);
