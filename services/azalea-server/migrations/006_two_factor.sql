-- Two-factor sign-in with an authenticator app (TOTP).
--   totp_secret          base32 secret once 2FA is on, NULL when off
--   totp_pending_secret  secret shown during setup, until the first code confirms it
--   totp_last_step       last 30-second step a code was accepted for (no replays)
-- Recovery codes are single-use and stored as SHA-256 hashes.

ALTER TABLE users ADD COLUMN totp_secret TEXT;
ALTER TABLE users ADD COLUMN totp_pending_secret TEXT;
ALTER TABLE users ADD COLUMN totp_last_step INTEGER NOT NULL DEFAULT 0;

CREATE TABLE IF NOT EXISTS recovery_codes (
  id TEXT PRIMARY KEY NOT NULL,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  code_hash TEXT NOT NULL,
  used_at TEXT,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_recovery_codes_user ON recovery_codes(user_id);

INSERT OR REPLACE INTO meta (key, value) VALUES ('schema_006_two_factor', '1');
