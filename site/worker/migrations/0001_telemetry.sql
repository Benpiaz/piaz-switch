-- Piaz Switch's anonymous usage statistics (see telemetry/README.md).
-- One row per event, as the app sent it: the install is the salted hash of a
-- random ID, never the ID itself; no IP address, header or user agent is kept.

CREATE TABLE events (
  id TEXT PRIMARY KEY,          -- the event's random ID: a retry is stored once
  install TEXT NOT NULL,        -- sha256 of "piaz-switch-telemetry-v1:" + the install's random ID
  event TEXT NOT NULL,
  ts TEXT NOT NULL,             -- the hour it happened in, UTC
  day TEXT NOT NULL,            -- YYYY-MM-DD of ts
  schema INTEGER NOT NULL,      -- telemetry/schema.json's version the app sent it under
  app TEXT NOT NULL,
  channel TEXT NOT NULL,
  os TEXT NOT NULL,
  os_major TEXT,
  arch TEXT NOT NULL,
  lang TEXT NOT NULL,
  props TEXT NOT NULL,          -- the event's own fields, as JSON
  received_day TEXT NOT NULL    -- the UTC day the server took it (for the daily cap)
);

CREATE INDEX events_day_event ON events (day, event);
CREATE INDEX events_install_received ON events (install, received_day);

-- Installs whose data was deleted on request: their old queued events are refused (410).
CREATE TABLE forgotten (
  install TEXT PRIMARY KEY,
  day TEXT NOT NULL
);
