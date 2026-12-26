import Add from "@mui/icons-material/Add";
import Delete from "@mui/icons-material/Delete";
import Edit from "@mui/icons-material/Edit";
import History from "@mui/icons-material/History";
import Send from "@mui/icons-material/Send";
import WebhookIcon from "@mui/icons-material/Webhook";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Chip from "@mui/material/Chip";
import Skeleton from "@mui/material/Skeleton";
import Switch from "@mui/material/Switch";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { RowActionsMenu } from "@/components/row-actions-menu";
import { useDeleteWebhook, useSaveWebhook, useWebhooks } from "@/hooks/use-webhooks";
import { serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import type { WebhookOwner } from "@/lib/services/webhooks";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Webhook } from "@/types/webhooks";
import { DeliveryState } from "./delivery-state";
import { HistoryDialog } from "./history-dialog";
import { TestDialog } from "./test-dialog";
import { WebhookDialog } from "./webhook-dialog";

type Open = { dialog: "edit"; webhook: Webhook | null } | { dialog: "test" | "history" | "delete"; webhook: Webhook };

/** The webhooks of a station, or of the whole server when `owner` is `null`. */
export function WebhookList({ owner }: { owner: WebhookOwner }) {
  const { t } = useTranslation(["webhooks", "common"]);
  const { showError } = useSnackbar();
  const { data: webhooks, error } = useWebhooks(owner);
  const saveWebhook = useSaveWebhook(owner);
  const deleteWebhook = useDeleteWebhook(owner);
  const [open, setOpen] = useState<Open | null>(null);
  const close = () => setOpen(null);

  const handleDelete = (webhook: Webhook) =>
    deleteWebhook.mutate(webhook.id, {
      onSuccess: close,
      onError: (err) => reportHttpError(showError, err, "Failed to delete the webhook"),
    });

  const renderWebhook = (webhook: Webhook) => (
    <Box
      component="li"
      key={webhook.id}
      aria-label={webhook.name}
      sx={{
        display: "flex",
        alignItems: "flex-start",
        gap: 1,
        px: { xs: 1, sm: 2 },
        py: 1.5,
        border: 1,
        borderColor: "divider",
        borderRadius: 2,
      }}
    >
      <Box sx={{ flex: 1, minWidth: 0, display: "flex", flexDirection: "column", gap: 0.5 }}>
        <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
          <Typography sx={{ fontWeight: 600, overflowWrap: "anywhere" }}>{webhook.name}</Typography>
          <Chip size="small" variant="outlined" label={t(`kinds.${webhook.kind}`)} />
        </Box>
        <Typography variant="body2" color="text.secondary">
          {webhook.events.map((event) => t(`events.${event}.label`)).join(" · ")}
        </Typography>
        {webhook.last_delivery ? (
          <DeliveryState delivery={webhook.last_delivery} />
        ) : (
          <Typography variant="body2" color="text.secondary">
            {t("never_sent")}
          </Typography>
        )}
      </Box>
      <Switch
        checked={webhook.enabled}
        disabled={saveWebhook.isPending}
        onChange={(e) =>
          saveWebhook.mutate(
            { id: webhook.id, data: { enabled: e.target.checked } },
            { onError: (err) => reportHttpError(showError, err, "Failed to switch the webhook") },
          )
        }
        slotProps={{ input: { "aria-label": t("enabled_named", { name: webhook.name }) } }}
      />
      <RowActionsMenu
        actions={[
          {
            label: t("common:edit"),
            icon: <Edit fontSize="small" />,
            onClick: () => setOpen({ dialog: "edit", webhook }),
          },
          {
            label: t("test"),
            icon: <Send fontSize="small" />,
            onClick: () => setOpen({ dialog: "test", webhook }),
          },
          {
            label: t("history"),
            icon: <History fontSize="small" />,
            onClick: () => setOpen({ dialog: "history", webhook }),
          },
          {
            label: t("common:delete"),
            icon: <Delete fontSize="small" />,
            destructive: true,
            onClick: () => setOpen({ dialog: "delete", webhook }),
          },
        ]}
      />
    </Box>
  );

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
      <Box
        sx={{
          display: "flex",
          flexDirection: { xs: "column", sm: "row" },
          alignItems: { xs: "flex-start", sm: "center" },
          justifyContent: "space-between",
          gap: 2,
        }}
      >
        <Typography variant="body2" color="text.secondary">
          {t(owner === null ? "intro_server" : "intro_station")}
        </Typography>
        <Button
          variant="contained"
          startIcon={<Add />}
          onClick={() => setOpen({ dialog: "edit", webhook: null })}
          sx={{ flexShrink: 0 }}
        >
          {t("add")}
        </Button>
      </Box>

      {!webhooks ? (
        error ? (
          <Alert severity="error">{serverMessage(error)}</Alert>
        ) : (
          <Skeleton variant="rounded" height={160} />
        )
      ) : webhooks.length === 0 ? (
        <Box sx={{ py: 6, textAlign: "center", color: "text.secondary" }}>
          <WebhookIcon sx={{ fontSize: 48, mb: 1, opacity: 0.3 }} />
          <Typography>{t("empty")}</Typography>
        </Box>
      ) : (
        <Box component="ul" sx={{ display: "flex", flexDirection: "column", gap: 1, m: 0, p: 0, listStyle: "none" }}>
          {webhooks.map(renderWebhook)}
        </Box>
      )}

      {open?.dialog === "edit" && <WebhookDialog owner={owner} webhook={open.webhook} onClose={close} />}
      {open?.dialog === "test" && <TestDialog owner={owner} webhook={open.webhook} onClose={close} />}
      {open?.dialog === "history" && <HistoryDialog owner={owner} webhook={open.webhook} onClose={close} />}
      {open?.dialog === "delete" && (
        <ConfirmDialog
          title={t("delete_title")}
          message={t("delete_message", { name: open.webhook.name })}
          confirmLabel={deleteWebhook.isPending ? t("common:deleting") : t("common:delete")}
          pending={deleteWebhook.isPending}
          onConfirm={() => handleDelete(open.webhook)}
          onClose={close}
        />
      )}
    </Box>
  );
}
