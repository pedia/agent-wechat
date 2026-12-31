//! Registry settings are separate from the official operating profile.
use super::*;
use wechat_error::codes;
/// Hub policy; this is never written into an official WeChat profile.
#[derive(Clone, Debug, Serialize, Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountSettings {
    /// Largest advertised size in bytes that the daemon downloads automatically for this account,
    /// from 0 to 536870912. Thumbnails and voice notes are always downloaded, and 0 limits
    /// automatic downloads to those; the default is 52428800.
    #[ts(type = "number")]
    pub auto_download_max_bytes: u64,
    /// Accept every incoming pending transfer automatically after it arrives. Disabled by default.
    pub auto_accept_transfers: bool,
    /// Open eligible ordinary red packets automatically after they arrive. Disabled by default.
    pub auto_open_red_packets: bool,
}
/// Fields that can be changed on an account's settings resource.
#[derive(Clone, Debug, Default, Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountSettingsUpdate {
    /// Largest advertised size in bytes to download automatically, from 0 to 536870912.
    #[ts(type = "number", optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_download_max_bytes: Option<u64>,
    /// Whether to accept every incoming pending transfer automatically.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_accept_transfers: Option<bool>,
    /// Whether to open eligible ordinary red packets automatically.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_open_red_packets: Option<bool>,
}
impl Default for AccountSettings {
    fn default() -> Self {
        Self {
            auto_download_max_bytes: 50 * 1024 * 1024,
            auto_accept_transfers: false,
            auto_open_red_packets: false,
        }
    }
}
impl Store {
    pub fn account_settings(&self, account: &str) -> Result<AccountSettings> {
        let mut db = self.registry()?;
        db.require_registered(account)?;
        use rusqlite::OptionalExtension;
        let settings = db
            .query_row(
                "SELECT auto_download_max_bytes,auto_accept_transfers,auto_open_red_packets \
                 FROM account_settings WHERE account_id=?1",
                [account],
                |r| {
                    Ok((
                        r.get::<_, u64>(0)?,
                        r.get::<_, bool>(1)?,
                        r.get::<_, bool>(2)?,
                    ))
                },
            )
            .optional()?;
        Ok(
            settings.map_or_else(AccountSettings::default, |(limit, accept, open)| {
                AccountSettings {
                    auto_download_max_bytes: limit,
                    auto_accept_transfers: accept,
                    auto_open_red_packets: open,
                }
            }),
        )
    }
    pub fn set_account_settings(&self, account: &str, settings: &AccountSettings) -> Result<()> {
        if settings.auto_download_max_bytes > wechat_media::MAX_FILE_BYTES as u64 {
            bail!(codes::INVALID_AUTO_DOWNLOAD_LIMIT);
        }
        let previous = self.account_settings(account)?;
        let accept_cursor = !previous.auto_accept_transfers && settings.auto_accept_transfers;
        let red_packet_cursor = !previous.auto_open_red_packets && settings.auto_open_red_packets;
        let cursor = if accept_cursor || red_packet_cursor {
            Some(
                self.newest_events(account, 1)?
                    .last()
                    .map_or(Ok(0), |event| event.cursor.parse::<i64>())?
                    .to_string(),
            )
        } else {
            None
        };
        let mut db = self.registry()?;
        db.require_registered(account)?;
        db.execute(
            "INSERT INTO account_settings( \
                 account_id,auto_download_max_bytes,auto_accept_transfers,auto_open_red_packets \
             ) VALUES(?1,?2,?3,?4) ON CONFLICT(account_id) DO UPDATE SET \
                 auto_download_max_bytes=excluded.auto_download_max_bytes, \
                 auto_accept_transfers=excluded.auto_accept_transfers, \
                 auto_open_red_packets=excluded.auto_open_red_packets",
            params![
                account,
                settings.auto_download_max_bytes,
                settings.auto_accept_transfers,
                settings.auto_open_red_packets
            ],
        )?;
        drop(db);
        if let Some(cursor) = cursor {
            if accept_cursor {
                self.put_runtime(account, "auto-transfer-cursor", cursor.as_bytes())?;
            }
            if red_packet_cursor {
                self.put_runtime(account, "auto-red-packet-cursor", cursor.as_bytes())?;
            }
        }
        Ok(())
    }

    pub fn resolve_account(&self, value: &str) -> Result<String> {
        if self.accounts()?.iter().any(|a| a.id == value) {
            return Ok(value.into());
        }
        let db = self.registry()?;
        db.query_row(
            "SELECT s.account_id FROM account_settings s JOIN accounts a ON a.id=s.account_id WHERE s.alias=?1 AND a.removed_at IS NULL",
            [value],
            |r| r.get(0),
        )
        .context("account not found")
    }
    pub fn account_alias(&self, account: &str) -> Result<Option<String>> {
        self.account(account)?;
        let db = self.registry()?;
        use rusqlite::OptionalExtension;
        Ok(db
            .query_row(
                "SELECT alias FROM account_settings WHERE account_id=?1",
                [account],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }
    pub fn set_account_alias(&self, account: &str, alias: &str) -> Result<()> {
        self.account(account)?;
        if alias.is_empty()
            || alias.len() > 64
            || !alias
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            bail!("invalid account alias");
        }
        if alias != account && self.accounts()?.iter().any(|a| a.id == alias) {
            bail!(codes::ACCOUNT_ALIAS_CONFLICT);
        }
        let mut db = self.registry()?;
        db.require_registered(account)?;
        let tx = db.transaction()?;
        use rusqlite::OptionalExtension;
        let existing: Option<String> = tx
            .query_row(
                "SELECT s.account_id FROM account_settings s JOIN accounts a ON a.id=s.account_id WHERE s.alias=?1 AND a.removed_at IS NULL",
                [alias],
                |r| r.get(0),
            )
            .optional()?;
        if existing.is_some_and(|id| id != account) {
            bail!(codes::ACCOUNT_ALIAS_CONFLICT);
        }
        tx.execute("INSERT INTO account_settings(account_id,alias)VALUES(?1,?2) ON CONFLICT(account_id)DO UPDATE SET alias=excluded.alias",params![account,alias])?;
        tx.commit()?;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn media_settings_are_per_account_and_survive_reopening() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("data");
        let store = Store::open(&path).unwrap();
        store.create_account("a").unwrap();
        store.create_account("b").unwrap();
        assert_eq!(
            store.account_settings("a").unwrap().auto_download_max_bytes,
            52_428_800
        );
        store.set_account_alias("a", "personal").unwrap();
        store
            .set_account_settings(
                "a",
                &AccountSettings {
                    auto_download_max_bytes: 0,
                    auto_accept_transfers: false,
                    auto_open_red_packets: false,
                },
            )
            .unwrap();
        assert_eq!(
            store.account_settings("b").unwrap().auto_download_max_bytes,
            52_428_800
        );
        assert!(!store.account_settings("a").unwrap().auto_accept_transfers);
        assert!(!store.account_settings("a").unwrap().auto_open_red_packets);
        assert_eq!(
            store.account_alias("a").unwrap().as_deref(),
            Some("personal")
        );
        assert!(store
            .set_account_settings(
                "a",
                &AccountSettings {
                    auto_download_max_bytes: 536_870_913,
                    auto_accept_transfers: false,
                    auto_open_red_packets: false,
                }
            )
            .is_err());
        assert!(store
            .set_account_settings("absent", &AccountSettings::default())
            .is_err());
        drop(store);
        let store = Store::open(&path).unwrap();
        assert_eq!(
            store.account_settings("a").unwrap().auto_download_max_bytes,
            0
        );
        assert_eq!(
            store.account_settings("b").unwrap().auto_download_max_bytes,
            52_428_800
        );
    }
    #[test]
    fn upgrading_registry_settings_keeps_existing_accounts_and_aliases() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("data");
        let store = Store::open(&path).unwrap();
        store.create_account("a").unwrap();
        store.set_account_alias("a", "personal").unwrap();
        store
            .registry()
            .unwrap()
            .execute_batch(
                "ALTER TABLE account_settings DROP COLUMN auto_download_max_bytes;
                 ALTER TABLE account_settings DROP COLUMN auto_accept_transfers;
                 ALTER TABLE account_settings DROP COLUMN auto_open_red_packets;
                 ALTER TABLE access_tokens DROP COLUMN token_prefix;
                 ALTER TABLE access_tokens DROP COLUMN created_at;
                 ALTER TABLE access_tokens DROP COLUMN last_used_at;
                 ALTER TABLE access_tokens DROP COLUMN revoked_at;
                 PRAGMA user_version=3;",
            )
            .unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();
        assert_eq!(store.resolve_account("personal").unwrap(), "a");
        assert_eq!(
            store.account_settings("a").unwrap().auto_download_max_bytes,
            52_428_800
        );
    }
    #[test]
    fn aliases_are_unique_and_cannot_shadow_ids() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(&temp.path().join("data")).unwrap();
        store.create_account("a").unwrap();
        store.create_account("b").unwrap();
        store.set_account_alias("a", "personal").unwrap();
        assert_eq!(store.resolve_account("personal").unwrap(), "a");
        assert!(store.set_account_alias("b", "personal").is_err());
        assert!(store.set_account_alias("a", "b").is_err());
        store.set_account_alias("a", "a").unwrap();
        assert!(store.resolve_account("personal").is_err());
    }

    #[test]
    fn enabling_automatic_actions_starts_at_the_current_event_cursor() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(&temp.path().join("data")).unwrap();
        store.create_account("a").unwrap();
        let event = Diagnostic::new(
            EventKind::AccountPush,
            serde_json::json!({"state":"connected"}),
        );
        let first = store.append_event("a", &event).unwrap();
        store
            .set_account_settings(
                "a",
                &AccountSettings {
                    auto_accept_transfers: true,
                    ..AccountSettings::default()
                },
            )
            .unwrap();
        assert_eq!(
            store.runtime("a", "auto-transfer-cursor").unwrap(),
            Some(first.cursor.into_bytes())
        );

        let later = store.append_event("a", &event).unwrap();
        store
            .set_account_settings(
                "a",
                &AccountSettings {
                    auto_open_red_packets: true,
                    ..AccountSettings::default()
                },
            )
            .unwrap();
        assert_eq!(
            store.runtime("a", "auto-red-packet-cursor").unwrap(),
            Some(later.cursor.into_bytes())
        );
    }
}
