-- Work one replica does each period, however many run: each looks, and the
-- one that moves `due_at` on does it.
CREATE TABLE periodic_work (
  name   text PRIMARY KEY,
  due_at timestamptz NOT NULL
);

INSERT INTO periodic_work (name, due_at) VALUES ('maintenance', now());
