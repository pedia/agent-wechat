BEGIN;
ALTER TABLE account_settings
    ADD COLUMN auto_accept_transfers INTEGER NOT NULL DEFAULT 0 CHECK(auto_accept_transfers IN (0,1));
ALTER TABLE account_settings
    ADD COLUMN auto_open_red_packets INTEGER NOT NULL DEFAULT 0 CHECK(auto_open_red_packets IN (0,1));
PRAGMA user_version=6;
COMMIT;
