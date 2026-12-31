import { useEffect, useId, useState } from "react";
import type { AccountSettings as AccountSettingsData } from "@agent-wechat/shared";
import type { Connection } from "./connection.ts";
import { t } from "./i18n.ts";
import { Switch } from "./primitives/switch.tsx";
import { readableError } from "./session.ts";

type AutomationField = "autoAcceptTransfers" | "autoOpenRedPackets";

export function AutoPaymentSettings({ connection, account }: { connection: Connection; account: string }) {
  const transferId = useId();
  const redPacketId = useId();
  const [settings, setSettings] = useState<AccountSettingsData>();
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");

  useEffect(() => {
    const lifetime = new AbortController();
    setSettings(undefined);
    setBusy(false);
    setNotice("");
    void connection.session.client
      .accountSettings(account, lifetime.signal)
      .then((next) => {
        if (!lifetime.signal.aborted) setSettings(next);
      })
      .catch((error) => {
        if (!lifetime.signal.aborted) setNotice(readableError(error));
      });
    return () => lifetime.abort();
  }, [connection, account]);

  async function update(field: AutomationField, enabled: boolean) {
    if (busy || !settings) return;
    setBusy(true);
    setNotice("");
    try {
      const saved = await connection.session.client.updateAccountSettings(account, { [field]: enabled });
      setSettings(saved);
      setNotice(t("accountSettings.autoPaymentSaved"));
    } catch (error) {
      setNotice(readableError(error));
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <div className="setting">
        <span>
          <strong>{t("accountSettings.autoAcceptTransfers")}</strong>
          <small>{t("accountSettings.autoAcceptTransfersHelp")}</small>
        </span>
        <Switch
          id={transferId}
          label={t("accountSettings.autoAcceptTransfers")}
          checked={settings?.autoAcceptTransfers ?? false}
          disabled={busy || !settings}
          loading={busy}
          onChange={(enabled) => void update("autoAcceptTransfers", enabled)}
        />
      </div>
      <div className="setting">
        <span>
          <strong>{t("accountSettings.autoOpenRedPackets")}</strong>
          <small>{t("accountSettings.autoOpenRedPacketsHelp")}</small>
        </span>
        <Switch
          id={redPacketId}
          label={t("accountSettings.autoOpenRedPackets")}
          checked={settings?.autoOpenRedPackets ?? false}
          disabled={busy || !settings}
          loading={busy}
          onChange={(enabled) => void update("autoOpenRedPackets", enabled)}
        />
      </div>
      <p>{t("accountSettings.autoPaymentWarning")}</p>
      {notice && (
        <p role="status" className="settings-status-note">
          {notice}
        </p>
      )}
    </>
  );
}
