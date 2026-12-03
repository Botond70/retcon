#!/usr/bin/env bash
set -euo pipefail

db_url="${DATABASE_URL:-sqlite://retcon.db?mode=rwc}"
case "$db_url" in
  sqlite://*) db_path="${db_url#sqlite://}" ;;
  *) printf 'DATABASE_URL must use SQLite: %s\n' "$db_url" >&2; exit 1 ;;
esac
db_path="${db_path%%\?*}"
if [ -z "$db_path" ]; then
  printf 'DATABASE_URL must include a SQLite database path.\n' >&2
  exit 1
fi
if ! command -v sqlite3 >/dev/null 2>&1; then
  printf 'sqlite3 is required to seed the demo database.\n' >&2
  exit 1
fi

if ! user_count=$(sqlite3 -batch "$db_path" "SELECT count(*) FROM users WHERE username = 'gm_alice';" 2>/dev/null); then
  printf 'Database is not initialized. Start Retcon once to run migrations and seed demo users.\n' >&2
  exit 1
fi
if [ "$user_count" -eq 0 ]; then
  printf 'Demo user gm_alice is missing. Start Retcon once to seed demo users.\n' >&2
  exit 1
fi

if [ "$(sqlite3 -batch "$db_path" "SELECT EXISTS(SELECT 1 FROM worlds WHERE name = 'Blackwater: The Bell Beneath the Tide');")" -eq 1 ]; then
  printf 'The Blackwater demo is already present; no changes made.\n'
  exit 0
fi

result=$(sqlite3 -batch -bail "$db_path" <<'SQL'
PRAGMA foreign_keys = ON;
BEGIN IMMEDIATE;

CREATE TEMP TABLE demo_clock (now_ms INTEGER NOT NULL);
INSERT INTO demo_clock VALUES (CAST(strftime('%s', 'now') AS INTEGER) * 1000);

CREATE TEMP TABLE seed_guard (enabled INTEGER NOT NULL);
INSERT INTO seed_guard
SELECT NOT EXISTS (
    SELECT 1 FROM worlds WHERE name = 'Blackwater: The Bell Beneath the Tide'
);

INSERT INTO worlds (name, description, owner_id, created_at, updated_at)
SELECT 'Blackwater: The Bell Beneath the Tide',
       'A four-day mystery at a lighthouse where the sea keeps its own history.',
       u.id, c.now_ms - 259200000, c.now_ms
FROM users u CROSS JOIN demo_clock c CROSS JOIN seed_guard g
WHERE u.username = 'gm_alice' AND g.enabled = 1;

CREATE TEMP TABLE demo_world (id INTEGER NOT NULL);
INSERT INTO demo_world
SELECT id FROM worlds
WHERE name = 'Blackwater: The Bell Beneath the Tide'
ORDER BY id DESC LIMIT 1;

INSERT INTO entries (world_id, created_at, created_by)
SELECT w.id, c.now_ms - 259200000, u.id
FROM demo_world w CROSS JOIN demo_clock c CROSS JOIN users u CROSS JOIN seed_guard g
WHERE u.username = 'gm_alice' AND g.enabled = 1;
CREATE TEMP TABLE demo_entries (name TEXT NOT NULL, id INTEGER NOT NULL);
INSERT INTO demo_entries
SELECT 'Mara Vale', id FROM entries WHERE world_id = (SELECT id FROM demo_world)
ORDER BY id DESC LIMIT 1;

INSERT INTO entries (world_id, created_at, created_by)
SELECT w.id, c.now_ms - 259200000, u.id
FROM demo_world w CROSS JOIN demo_clock c CROSS JOIN users u CROSS JOIN seed_guard g
WHERE u.username = 'gm_alice' AND g.enabled = 1;
INSERT INTO demo_entries
SELECT 'Blackwater Lighthouse', id FROM entries WHERE world_id = (SELECT id FROM demo_world)
ORDER BY id DESC LIMIT 1;

INSERT INTO entries (world_id, created_at, created_by)
SELECT w.id, c.now_ms - 259200000, u.id
FROM demo_world w CROSS JOIN demo_clock c CROSS JOIN users u CROSS JOIN seed_guard g
WHERE u.username = 'gm_alice' AND g.enabled = 1;
INSERT INTO demo_entries
SELECT 'The Tidebound', id FROM entries WHERE world_id = (SELECT id FROM demo_world)
ORDER BY id DESC LIMIT 1;

INSERT INTO entries (world_id, created_at, created_by)
SELECT w.id, c.now_ms - 86400000, u.id
FROM demo_world w CROSS JOIN demo_clock c CROSS JOIN users u CROSS JOIN seed_guard g
WHERE u.username = 'gm_alice' AND g.enabled = 1;
INSERT INTO demo_entries
SELECT 'The Bell Beneath Blackwater', id FROM entries WHERE world_id = (SELECT id FROM demo_world)
ORDER BY id DESC LIMIT 1;

CREATE TEMP TABLE demo_version_data (
    entry_name TEXT NOT NULL,
    seq INTEGER NOT NULL,
    day_offset INTEGER NOT NULL,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    summary TEXT NOT NULL,
    body TEXT NOT NULL,
    secret INTEGER NOT NULL,
    relationships TEXT NOT NULL
);

INSERT INTO demo_version_data VALUES
('Mara Vale', 1, -259200000, 'character', 'Mara Vale',
 'A keeper''s daughter returns with an unlit lantern.',
 'Day 1 - Mara Vale came to Blackwater Lighthouse carrying her father''s unlit lantern. The village said he drowned, but she found wet footprints leading uphill.',
 0, printf('[{"type":"lives-in","target":%d},{"type":"member-of","target":%d}]',
      (SELECT id FROM demo_entries WHERE name = 'Blackwater Lighthouse'),
      (SELECT id FROM demo_entries WHERE name = 'The Tidebound'))),
('Mara Vale', 2, -172800000, 'character', 'Mara Vale',
 'The lantern answers a bell no one else can hear.',
 'Day 1 - Mara Vale came to Blackwater Lighthouse carrying her father''s unlit lantern. The village said he drowned, but she found wet footprints leading uphill.\n\nDay 2 - At dawn the lantern rang like a glass bell. Far below the cliff, something answered from under the tide.',
 0, printf('[{"type":"lives-in","target":%d},{"type":"member-of","target":%d}]',
      (SELECT id FROM demo_entries WHERE name = 'Blackwater Lighthouse'),
      (SELECT id FROM demo_entries WHERE name = 'The Tidebound'))),
('Mara Vale', 3, -86400000, 'character', 'Mara Vale',
 'She finds her own name in a ledger older than the lighthouse.',
 'Day 1 - Mara Vale came to Blackwater Lighthouse carrying her father''s unlit lantern. The village said he drowned, but she found wet footprints leading uphill.\n\nDay 2 - At dawn the lantern rang like a glass bell. Far below the cliff, something answered from under the tide.\n\nDay 3 - In the keeper''s locked room, Mara found a salt-swollen ledger. Her name was written there in her mother''s hand, dated twenty years before Mara was born.',
 0, printf('[{"type":"lives-in","target":%d},{"type":"member-of","target":%d}]',
      (SELECT id FROM demo_entries WHERE name = 'Blackwater Lighthouse'),
      (SELECT id FROM demo_entries WHERE name = 'The Tidebound'))),
('Mara Vale', 4, 0, 'character', 'Mara Vale',
 'She lights the lantern and learns what became of her mother.',
 'Day 1 - Mara Vale came to Blackwater Lighthouse carrying her father''s unlit lantern. The village said he drowned, but she found wet footprints leading uphill.\n\nDay 2 - At dawn the lantern rang like a glass bell. Far below the cliff, something answered from under the tide.\n\nDay 3 - In the keeper''s locked room, Mara found a salt-swollen ledger. Her name was written there in her mother''s hand, dated twenty years before Mara was born.\n\nDay 4 - Mara lit the lantern. A warm voice rose from the submerged bell: her mother had become its keeper, guiding every lost sailor home. The tide withdrew, and the footprints appeared again, this time leading out of the sea.',
 0, printf('[{"type":"lives-in","target":%d},{"type":"member-of","target":%d}]',
      (SELECT id FROM demo_entries WHERE name = 'Blackwater Lighthouse'),
      (SELECT id FROM demo_entries WHERE name = 'The Tidebound'))),
('Blackwater Lighthouse', 1, -259200000, 'place', 'Blackwater Lighthouse',
 'A shuttered light above a village that fears the sea.',
 'Day 1 - The lighthouse had been dark since the keeper vanished. Every door was locked from the inside.',
 0, '[]'),
('Blackwater Lighthouse', 2, -172800000, 'place', 'Blackwater Lighthouse',
 'A bell rings beneath the cliff at low tide.',
 'Day 1 - The lighthouse had been dark since the keeper vanished. Every door was locked from the inside.\n\nDay 2 - At low tide, the iron lantern room trembled. A bell rang from beneath the cliff, though the tower held no bell.',
 0, '[]'),
('Blackwater Lighthouse', 3, 0, 'place', 'Blackwater Lighthouse',
 'The lantern burns again, and the sea has receded from the cliff.',
 'Day 1 - The lighthouse had been dark since the keeper vanished. Every door was locked from the inside.\n\nDay 2 - At low tide, the iron lantern room trembled. A bell rang from beneath the cliff, though the tower held no bell.\n\nDay 4 - A blue flame now burns in the lantern room. The old tide marks are dry, and a stairway down the cliff has emerged.',
 0, '[]'),
('The Tidebound', 1, -259200000, 'faction', 'The Tidebound',
 'A small circle of lighthouse keepers who remember the old warnings.',
 'Day 1 - The Tidebound keep the coast''s stories: never answer a bell from beneath the water, and never let a keeper die unnamed.',
 0, '[]'),
('The Bell Beneath Blackwater', 1, -86400000, 'lore', 'The Bell Beneath Blackwater',
 'A secret known only to the game master: Mara''s mother is still keeping watch.',
 'Day 3 - The bell is not a warning. Mara''s mother is alive within it, bound there by the lantern to guide the drowned.',
 1, printf('[{"type":"beneath","target":%d}]',
      (SELECT id FROM demo_entries WHERE name = 'Blackwater Lighthouse'))),
('The Bell Beneath Blackwater', 2, 0, 'lore', 'The Bell Beneath Blackwater',
 'The truth is revealed: the bell carries the voices of the lost safely home.',
 'Day 4 - The bell carries no curse. It is a beacon for the drowned, and Mara''s mother has kept it ringing so every lost sailor can find the shore.',
 0, printf('[{"type":"beneath","target":%d}]',
      (SELECT id FROM demo_entries WHERE name = 'Blackwater Lighthouse')));

INSERT INTO entry_versions
    (entry_id, seq, created_at, author_id, deleted, kind, name, summary, body, secret, relationships)
SELECT e.id, d.seq, c.now_ms + d.day_offset, u.id, 0, d.kind, d.name, d.summary, d.body, d.secret, d.relationships
FROM demo_version_data d
JOIN demo_entries e ON e.name = d.entry_name
CROSS JOIN demo_clock c
JOIN users u ON u.username = 'gm_alice'
CROSS JOIN seed_guard g
WHERE g.enabled = 1
ORDER BY e.id, d.seq;

CREATE TEMP TABLE demo_session_data (title TEXT NOT NULL, notes TEXT NOT NULL, day_offset INTEGER NOT NULL);
INSERT INTO demo_session_data VALUES
('Day 1 - The Unlit Lantern', 'Mara returns to the lighthouse.', -259200000),
('Day 2 - The Answering Bell', 'A sound rises from beneath the tide.', -172800000),
('Day 3 - The Keeper''s Ledger', 'Mara finds her name in her mother''s old ledger.', -86400000),
('Day 4 - The Blue Flame', 'The truth is revealed; the lantern shines again.', 0);

INSERT INTO sessions (world_id, title, notes, recorded_at, created_at, created_by)
SELECT w.id, s.title, s.notes, c.now_ms + s.day_offset, c.now_ms, u.id
FROM demo_session_data s
CROSS JOIN demo_world w
CROSS JOIN demo_clock c
JOIN users u ON u.username = 'gm_alice'
CROSS JOIN seed_guard g
WHERE g.enabled = 1;

SELECT CASE WHEN g.enabled = 1 THEN printf(
    'Seeded Blackwater: %d entries, %d versions, %d sessions.',
    (SELECT count(*) FROM entries WHERE world_id = (SELECT id FROM demo_world)),
    (SELECT count(*) FROM entry_versions v JOIN entries e ON e.id = v.entry_id WHERE e.world_id = (SELECT id FROM demo_world)),
    (SELECT count(*) FROM sessions WHERE world_id = (SELECT id FROM demo_world)))
ELSE 'The Blackwater demo is already present; no changes made.' END
FROM seed_guard g;

COMMIT;
SQL
)

printf '%s\n' "$result"