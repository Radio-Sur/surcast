import Box from "@mui/material/Box";
import Typography from "@mui/material/Typography";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import { formatDateTime } from "@/lib/format-date-time";
import type { WebhookDelivery } from "@/types/webhooks";

const ERRORS = [
  "timeout",
  "connection",
  "address_refused",
  "redirect",
  "template",
  "empty_message",
  "outdated",
  "disabled",
] as const;

const STATE_COLORS: Record<WebhookDelivery["state"], string> = {
  pending: "warning.main",
  delivered: "success.main",
  failed: "error.main",
};

export function deliveryError(t: TFunction<"webhooks">, { error, response_status: status }: WebhookDelivery) {
  if (error === null) return null;
  const known = ERRORS.find((name) => name === error);
  if (known) return t(`error_${known}`);
  if (status === 401 || status === 403) return t("error_status_denied", { status });
  if (status === 404 || status === 410) return t("error_status_missing", { status });
  return t("error_status", { status });
}

/** Colour, state, event and time of a delivery, and what went wrong. */
export function DeliveryState({ delivery }: { delivery: WebhookDelivery }) {
  const { t, i18n } = useTranslation("webhooks");
  const error = deliveryError(t, delivery);
  const retrying = delivery.state === "pending" && error !== null;
  return (
    <Box sx={{ minWidth: 0 }}>
      <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", columnGap: 1 }}>
        <Box sx={{ width: 8, height: 8, borderRadius: "50%", flexShrink: 0, bgcolor: STATE_COLORS[delivery.state] }} />
        <Typography variant="body2">{t(retrying ? "state_retrying" : `state_${delivery.state}`)}</Typography>
        <Typography variant="body2" color="text.secondary">
          {t(`events.${delivery.event_type}.label`)} · {formatDateTime(delivery.created_at, i18n.language)}
          {delivery.attempts > 1 && ` · ${t("attempts", { count: delivery.attempts })}`}
        </Typography>
      </Box>
      {error && (
        <Typography variant="body2" color={retrying ? "text.secondary" : "error"}>
          {error}
        </Typography>
      )}
    </Box>
  );
}
