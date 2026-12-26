import Alert from "@mui/material/Alert";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogContentText from "@mui/material/DialogContentText";
import DialogTitle from "@mui/material/DialogTitle";
import { useTranslation } from "react-i18next";
import type { StreamConfirmAction } from "@/hooks/use-station-detail";

export function StreamConfirmDialog({
  action,
  djName,
  isPending,
  onConfirm,
  onClose,
}: {
  action: StreamConfirmAction | null;
  /** The DJ on air, if there is one. */
  djName: string | null;
  isPending: boolean;
  onConfirm: () => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const texts = {
    stop: {
      title: t("stations:stream_stop_title"),
      message: t("stations:stream_stop_message"),
      confirm: t("common:stop"),
      pending: t("stations:stream_stopping"),
    },
    restart: {
      title: t("stations:stream_restart_title"),
      message: t("stations:stream_restart_message"),
      confirm: t("common:restart"),
      pending: t("stations:stream_restarting"),
    },
    disconnect: {
      title: t("live:disconnect_title"),
      message: t("live:disconnect_message", { name: djName ?? "DJ" }),
      confirm: t("live:disconnect"),
      pending: t("live:disconnecting"),
    },
  }[action ?? "stop"];

  return (
    <Dialog open={action !== null} onClose={isPending ? undefined : onClose}>
      <DialogTitle>{texts.title}</DialogTitle>
      <DialogContent sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <DialogContentText>{texts.message}</DialogContentText>
        {djName && action !== "disconnect" && (
          <Alert severity="warning">{t("live:on_air_warning", { name: djName })}</Alert>
        )}
      </DialogContent>
      <DialogActions sx={{ px: 3, pb: 2 }}>
        <Button onClick={onClose} disabled={isPending}>
          {t("common:cancel")}
        </Button>
        <Button
          variant="contained"
          color={action === "restart" ? "primary" : "error"}
          onClick={onConfirm}
          disabled={isPending}
          loading={isPending}
        >
          {isPending ? texts.pending : texts.confirm}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
