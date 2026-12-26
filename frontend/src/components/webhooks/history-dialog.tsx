import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import Skeleton from "@mui/material/Skeleton";
import TablePagination from "@mui/material/TablePagination";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useWebhookDeliveries } from "@/hooks/use-webhooks";
import { serverMessage } from "@/lib/is-http-error";
import type { WebhookOwner } from "@/lib/services/webhooks";
import type { Webhook } from "@/types/webhooks";
import { DeliveryState } from "./delivery-state";

const PER_PAGE = 10;

/** Mount it to open it. */
export function HistoryDialog({
  owner,
  webhook,
  onClose,
}: {
  owner: WebhookOwner;
  webhook: Webhook;
  onClose: () => void;
}) {
  const { t } = useTranslation(["webhooks", "common"]);
  const titleId = useId();
  const [page, setPage] = useState(0);
  const { data, error } = useWebhookDeliveries(owner, webhook.id, page + 1, PER_PAGE);

  return (
    <Dialog open onClose={onClose} maxWidth="sm" fullWidth aria-labelledby={titleId}>
      <DialogTitle id={titleId}>{t("history_title", { name: webhook.name })}</DialogTitle>
      <DialogContent>
        <Typography variant="body2" color="text.secondary" sx={{ mb: 2 }}>
          {t("history_help")}
        </Typography>
        {!data ? (
          error ? (
            <Alert severity="error">{serverMessage(error)}</Alert>
          ) : (
            <Skeleton variant="rounded" height={160} />
          )
        ) : data.total === 0 ? (
          <Typography color="text.secondary" sx={{ py: 4, textAlign: "center" }}>
            {t("history_empty")}
          </Typography>
        ) : (
          <>
            <Box component="ul" sx={{ m: 0, p: 0, listStyle: "none" }}>
              {data.deliveries.map((delivery) => (
                <Box component="li" key={delivery.id} sx={{ py: 1, borderTop: 1, borderColor: "divider" }}>
                  <DeliveryState delivery={delivery} />
                </Box>
              ))}
            </Box>
            {data.total > PER_PAGE && (
              <TablePagination
                component="div"
                count={data.total}
                page={page}
                rowsPerPage={PER_PAGE}
                rowsPerPageOptions={[PER_PAGE]}
                onPageChange={(_, next) => setPage(next)}
                labelDisplayedRows={({ from, to, count }) => `${from}–${to} / ${count}`}
              />
            )}
          </>
        )}
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>{t("common:close")}</Button>
      </DialogActions>
    </Dialog>
  );
}
