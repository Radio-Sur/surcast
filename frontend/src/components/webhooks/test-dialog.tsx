import Alert from "@mui/material/Alert";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogContentText from "@mui/material/DialogContentText";
import DialogTitle from "@mui/material/DialogTitle";
import MenuItem from "@mui/material/MenuItem";
import TextField from "@mui/material/TextField";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useTestWebhook } from "@/hooks/use-webhooks";
import { reportHttpError } from "@/lib/report-error";
import type { WebhookOwner } from "@/lib/services/webhooks";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Webhook, WebhookEvent } from "@/types/webhooks";
import { deliveryError } from "./delivery-state";

/** Mount it to open it. */
export function TestDialog({
  owner,
  webhook,
  onClose,
}: {
  owner: WebhookOwner;
  webhook: Webhook;
  onClose: () => void;
}) {
  const { t } = useTranslation(["webhooks", "common"]);
  const { showError } = useSnackbar();
  const titleId = useId();
  const test = useTestWebhook(owner);
  const [event, setEvent] = useState(webhook.events[0]);

  return (
    <Dialog open onClose={onClose} maxWidth="xs" fullWidth aria-labelledby={titleId}>
      <DialogTitle id={titleId}>{t("test_title", { name: webhook.name })}</DialogTitle>
      <DialogContent sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <DialogContentText>{t(webhook.kind === "tunein" ? "test_help_tunein" : "test_help")}</DialogContentText>
        {webhook.events.length > 1 && (
          <TextField
            select
            size="small"
            label={t("test_event")}
            value={event}
            onChange={(e) => {
              setEvent(e.target.value as WebhookEvent);
              test.reset();
            }}
          >
            {webhook.events.map((option) => (
              <MenuItem key={option} value={option}>
                {t(`events.${option}.label`)}
              </MenuItem>
            ))}
          </TextField>
        )}
        {test.data && (
          <Alert severity={test.data.state === "delivered" ? "success" : "error"}>
            {deliveryError(t, test.data) ?? t("test_delivered")}
          </Alert>
        )}
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>{t("common:close")}</Button>
        <Button
          variant="contained"
          disabled={test.isPending}
          onClick={() =>
            test.mutate(
              { id: webhook.id, event },
              { onError: (err) => reportHttpError(showError, err, "Failed to test the webhook") },
            )
          }
        >
          {test.isPending ? t("test_sending") : t("test_send")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
