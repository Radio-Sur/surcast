import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import MenuItem from "@mui/material/MenuItem";
import TextField from "@mui/material/TextField";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useIsMobile } from "@/hooks/use-is-mobile";
import { useSaveWebhook } from "@/hooks/use-webhooks";
import { reportHttpError } from "@/lib/report-error";
import type { WebhookOwner } from "@/lib/services/webhooks";
import { WEBHOOK_KINDS } from "@/lib/webhook-events";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Webhook, WebhookKind } from "@/types/webhooks";
import { EventPicker } from "./event-picker";
import { MessageEditor } from "./message-editor";
import { TargetFields } from "./target-fields";
import { isComplete, toForm, toRequest, type WebhookForm } from "./webhook-form";

/** Mount it to open it. */
export function WebhookDialog({
  owner,
  webhook,
  onClose,
}: {
  owner: WebhookOwner;
  /** `null` creates a new webhook. */
  webhook: Webhook | null;
  onClose: () => void;
}) {
  const { t } = useTranslation(["webhooks", "common"]);
  const { showSnackbar, showError } = useSnackbar();
  const fullScreen = useIsMobile();
  const titleId = useId();
  const saveWebhook = useSaveWebhook(owner);
  const [form, setForm] = useState(() => toForm(webhook));

  const change = (patch: Partial<WebhookForm>) => setForm((prev) => ({ ...prev, ...patch }));

  const handleSave = () => {
    const data = toRequest(form);
    saveWebhook.mutate(webhook ? { id: webhook.id, data } : { data }, {
      onSuccess: () => {
        showSnackbar(t("saved"), "success");
        onClose();
      },
      onError: (err) => reportHttpError(showError, err, "Failed to save the webhook"),
    });
  };

  return (
    <Dialog open onClose={onClose} maxWidth="md" fullWidth fullScreen={fullScreen} aria-labelledby={titleId}>
      <DialogTitle id={titleId}>{t(webhook ? "edit" : "add")}</DialogTitle>
      <DialogContent>
        <Box sx={{ display: "flex", flexDirection: "column", gap: 2, mt: 1 }}>
          <TextField
            select
            size="small"
            label={t("kind")}
            value={form.kind}
            disabled={webhook !== null}
            // An address typed for one service is of no use to another.
            onChange={(e) =>
              setForm({ ...toForm(null), name: form.name, events: form.events, kind: e.target.value as WebhookKind })
            }
          >
            {/* TuneIn shows the songs of one station. */}
            {WEBHOOK_KINDS.filter((kind) => owner !== null || kind !== "tunein").map((kind) => (
              <MenuItem key={kind} value={kind}>
                {t(`kinds.${kind}`)}
              </MenuItem>
            ))}
          </TextField>
          <TextField
            size="small"
            required
            label={t("name")}
            value={form.name}
            onChange={(e) => change({ name: e.target.value })}
            slotProps={{ htmlInput: { maxLength: 255 } }}
          />
          <TargetFields
            form={form}
            isNew={webhook === null}
            hasSecret={webhook?.kind === "generic" && webhook.config.has_secret}
            onChange={change}
          />
          {form.kind !== "tunein" && (
            <EventPicker forServer={owner === null} selected={form.events} onChange={(events) => change({ events })} />
          )}
          {(form.kind === "discord" || form.kind === "slack" || form.kind === "telegram") && form.events.length > 0 && (
            <MessageEditor
              owner={owner}
              kind={form.kind}
              events={form.events}
              message={form.message}
              onChange={(message) => change({ message })}
            />
          )}
        </Box>
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>{t("common:cancel")}</Button>
        <Button
          variant="contained"
          disabled={!isComplete(form, webhook === null) || saveWebhook.isPending}
          onClick={handleSave}
        >
          {saveWebhook.isPending ? t("common:saving") : t("common:save")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
