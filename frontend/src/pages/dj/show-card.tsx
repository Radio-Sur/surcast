import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { LiveChip, liveTime } from "@/components/live-chip";
import { formatDateTime } from "@/lib/format-date-time";
import { TabCard } from "@/pages/stations/tab-card";
import { secondsUntil, type TimedDjStatus, useNow } from "./hooks";

const WARNING_SECONDS = 5 * 60;
/** Within this time the hour alone says which day is meant. */
const SAME_DAY_SECONDS = 12 * 60 * 60;

/** Who is on air, how much time is left, and when the DJ may connect. */
export function ShowCard({ status }: { status: TimedDjStatus }) {
  const { t, i18n } = useTranslation();
  const now = useNow();
  const { station, live_enabled, enforce_schedule, current_slot, next_slot, on_air, clockAhead } = status;

  const until = (moment: string) => secondsUntil(moment, now, clockAhead);
  const describe = (moment: string) =>
    until(moment) < SAME_DAY_SECONDS
      ? new Date(moment).toLocaleTimeString(i18n.language, { timeStyle: "short" })
      : formatDateTime(moment, i18n.language);

  const endsAt = current_slot?.ends_at;
  const left = endsAt ? until(endsAt) : null;
  const isMe = on_air?.streamer_id === status.id;

  return (
    <TabCard title={t("dj:show_title")}>
      <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        {!live_enabled && <Alert severity="warning">{t("dj:input_off")}</Alert>}
        {live_enabled && !station.is_started && <Alert severity="warning">{t("dj:not_started")}</Alert>}

        <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
          {on_air && <LiveChip />}
          <Typography sx={{ fontWeight: isMe ? 700 : undefined, overflowWrap: "anywhere" }}>
            {isMe
              ? t("dj:you_on_air")
              : on_air
                ? t("dj:other_on_air", { name: on_air.streamer_name })
                : t("dj:nobody_on_air")}
          </Typography>
        </Box>

        {left !== null && endsAt && (
          <>
            <Box>
              <Typography variant="body2" color="text.secondary">
                {t("dj:time_left")}
              </Typography>
              <Typography
                role="timer"
                aria-label={t("dj:time_left")}
                variant="h3"
                component="div"
                color={left <= WARNING_SECONDS ? "error" : undefined}
                sx={{ fontVariantNumeric: "tabular-nums", fontWeight: 700 }}
              >
                {liveTime(left)}
              </Typography>
              <Typography variant="body2">{t("dj:slot_ends", { time: describe(endsAt) })}</Typography>
            </Box>
            {left <= WARNING_SECONDS && (
              <Alert severity="error" variant="filled">
                {enforce_schedule ? t("dj:ending_disconnect") : t("dj:ending")}
              </Alert>
            )}
            <Typography variant="body2" color="text.secondary">
              {enforce_schedule ? t("dj:disconnect_at_end") : t("dj:stay_after_end")}
            </Typography>
          </>
        )}

        {current_slot && !endsAt && <Typography variant="body2">{t("dj:slot_endless")}</Typography>}

        {!current_slot && enforce_schedule && (
          <Alert severity="info">
            {next_slot ? t("dj:connect_from", { time: describe(next_slot.starts_at) }) : t("dj:no_hours")}
          </Alert>
        )}
        {!current_slot && !enforce_schedule && <Typography variant="body2">{t("dj:connect_anytime")}</Typography>}

        {next_slot && (
          <Typography variant="body2" color="text.secondary">
            {t("dj:next_slot", {
              from: formatDateTime(next_slot.starts_at, i18n.language),
              to: new Date(next_slot.ends_at).toLocaleTimeString(i18n.language, { timeStyle: "short" }),
            })}
          </Typography>
        )}
      </Box>
    </TabCard>
  );
}
