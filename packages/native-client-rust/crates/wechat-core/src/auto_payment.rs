//! Receipt-time acceptance/opening of payments, controlled by account settings.
use super::*;
use anyhow::Result;
use std::sync::{atomic::Ordering, Arc};
use std::time::Duration;
use wechat_error::codes;

const TRANSFER_CURSOR: &str = "auto-transfer-cursor";
const RED_PACKET_CURSOR: &str = "auto-red-packet-cursor";

#[derive(Clone, Copy)]
enum AutomaticAction {
    AcceptTransfer,
    OpenRedPacket,
}

impl AutomaticAction {
    fn cursor_key(self) -> &'static str {
        match self {
            Self::AcceptTransfer => TRANSFER_CURSOR,
            Self::OpenRedPacket => RED_PACKET_CURSOR,
        }
    }
}

impl Core {
    pub(crate) fn start_auto_payment_worker(self: &Arc<Self>, account: &str) {
        let core = self.clone();
        let account = account.to_owned();
        tokio::spawn(async move {
            let _running = core.loop_running(crate::LoopKind::AutoPayment);
            loop {
                let pass = core.loop_pass(crate::LoopKind::AutoPayment);
                if core.stopping.load(Ordering::SeqCst) || core.store.account(&account).is_err() {
                    break;
                }
                core.auto_payment_pass(&account).await;
                drop(pass);
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
    }

    async fn auto_payment_pass(self: &Arc<Self>, account: &str) {
        match self.account_is_validated_and_connected(account) {
            Ok(true) => {}
            Ok(false) => return,
            Err(error) => {
                self.log_failure(account, "automatic payment availability check", &error);
                return;
            }
        }
        let core = self.clone();
        let account_owned = account.to_owned();
        let events =
            tokio::task::spawn_blocking(move || core.next_auto_payment_events(&account_owned))
                .await;
        let events = match events {
            Ok(Ok(Some(events))) => events,
            Ok(Ok(None)) => return,
            Ok(Err(error)) => {
                self.log_failure(account, "automatic payment event read", &error);
                return;
            }
            Err(error) => {
                let error = anyhow::anyhow!("automatic payment event reader failed: {error}");
                self.log_failure(account, "automatic payment event read", &error);
                return;
            }
        };
        for (action, event) in events {
            if self.stopping.load(Ordering::Acquire) {
                return;
            }
            if let Err(error) = self
                .process_auto_payment_event(account, action, event)
                .await
            {
                self.log_failure(account, "automatic payment action", &error);
            }
        }
    }

    fn next_auto_payment_events(
        &self,
        account: &str,
    ) -> Result<Option<Vec<(AutomaticAction, wechat_store::Event)>>> {
        let settings = self.store.account_settings(account)?;
        if !settings.auto_accept_transfers && !settings.auto_open_red_packets {
            return Ok(None);
        }
        let mut all = Vec::new();
        if settings.auto_accept_transfers {
            if let Some(events) =
                self.events_after_cursor(account, AutomaticAction::AcceptTransfer)?
            {
                all.extend(
                    events
                        .into_iter()
                        .map(|event| (AutomaticAction::AcceptTransfer, event)),
                );
            }
        }
        if settings.auto_open_red_packets {
            if let Some(events) =
                self.events_after_cursor(account, AutomaticAction::OpenRedPacket)?
            {
                all.extend(
                    events
                        .into_iter()
                        .map(|event| (AutomaticAction::OpenRedPacket, event)),
                );
            }
        }
        Ok(Some(all))
    }

    fn events_after_cursor(
        &self,
        account: &str,
        action: AutomaticAction,
    ) -> Result<Option<Vec<wechat_store::Event>>> {
        let key = action.cursor_key();
        let Some(cursor) = self.store.runtime(account, key)? else {
            self.set_cursor_to_latest(account, key)?;
            return Ok(None);
        };
        let cursor = std::str::from_utf8(&cursor)?.parse::<i64>()?;
        match self.store.events(account, cursor, 200) {
            Ok(events) => Ok(Some(events)),
            Err(error) if codes::EVENT_CURSOR_EXPIRED.is(&error) => {
                self.set_cursor_to_latest(account, key)?;
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    fn set_cursor_to_latest(&self, account: &str, key: &str) -> Result<()> {
        let cursor = self
            .store
            .newest_events(account, 1)?
            .last()
            .map_or(Ok(0), |event| event.cursor.parse::<i64>())?;
        self.store
            .put_runtime(account, key, cursor.to_string().as_bytes())
    }

    async fn process_auto_payment_event(
        self: &Arc<Self>,
        account: &str,
        automation: AutomaticAction,
        event: wechat_store::Event,
    ) -> Result<()> {
        let cursor = event.cursor.parse::<i64>()?;
        // Advance before the remote action: an interrupted or uncertain
        // attempt must not resend a payment action on worker restart.
        self.store.put_runtime(
            account,
            automation.cursor_key(),
            cursor.to_string().as_bytes(),
        )?;
        if event.kind != wechat_store::EventKind::MessageCommitted.as_str() {
            return Ok(());
        }
        let committed: crate::MessageCommittedEvent = serde_json::from_value(event.data)?;
        if committed.direction != crate::MessageDirection::Incoming || committed.origin != "live" {
            return Ok(());
        }
        let settings = self.store.account_settings(account)?;
        if !settings.auto_accept_transfers && !settings.auto_open_red_packets {
            return Ok(());
        }
        let core = self.clone();
        let account_owned = account.to_owned();
        let message_id = committed.message_id;
        let lookup_message_id = message_id.clone();
        let payment_action = tokio::task::spawn_blocking(move || {
            core.incoming_payment_action(&account_owned, &lookup_message_id)
        })
        .await??;
        match (automation, payment_action) {
            (
                AutomaticAction::AcceptTransfer,
                Some(crate::payments::IncomingPaymentAction::AcceptTransfer),
            ) if settings.auto_accept_transfers => {
                let result = self
                    .act_on_transfer(
                        account,
                        &message_id,
                        wechat_protocol::payments::TransferAction::Accept,
                    )
                    .await?;
                if !matches!(
                    result.outcome,
                    crate::TransferActionOutcome::Done | crate::TransferActionOutcome::Settled
                ) {
                    self.log_failure(
                        account,
                        "automatic transfer acceptance",
                        &anyhow::anyhow!("transfer acceptance ended as {:?}", result.outcome),
                    );
                }
            }
            (
                AutomaticAction::OpenRedPacket,
                Some(crate::payments::IncomingPaymentAction::OpenRedPacket),
            ) if settings.auto_open_red_packets => {
                let result = self.open_red_packet(account, &message_id).await?;
                if !matches!(
                    result.outcome,
                    crate::RedPacketOpenOutcome::Done | crate::RedPacketOpenOutcome::Settled
                ) {
                    self.log_failure(
                        account,
                        "automatic red-packet opening",
                        &anyhow::anyhow!("red-packet opening ended as {:?}", result.outcome),
                    );
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn incoming_payment_action(
        &self,
        account: &str,
        message_id: &str,
    ) -> Result<Option<crate::payments::IncomingPaymentAction>> {
        let state = self.account_state(account)?;
        let message = self.profile_reader(account)?.message(
            &crate::source_message_id(message_id)?,
            Some(&state.own_username),
        )?;
        Ok(crate::payments::incoming_payment_action(&message))
    }
}
