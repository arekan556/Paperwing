-- The local profile stores transfer history separately from engine state.
-- The meta column records the output path and byte counters.
CREATE TABLE download_history (
  gid           TEXT PRIMARY KEY NOT NULL,
  name          TEXT NOT NULL,
  uri           TEXT NOT NULL,
  dir           TEXT,
  total_length  INTEGER NOT NULL CHECK (total_length >= 0),
  status        TEXT NOT NULL,
  added_at      INTEGER NOT NULL,
  meta          TEXT NOT NULL
);
CREATE TABLE gpui_settings (
  id   INTEGER PRIMARY KEY CHECK (id = 1),
  data TEXT NOT NULL
);
CREATE TABLE gpui_dismissed (gid TEXT PRIMARY KEY NOT NULL);
