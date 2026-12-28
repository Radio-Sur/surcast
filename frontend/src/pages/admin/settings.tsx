import Save from "@mui/icons-material/Save";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import FormControlLabel from "@mui/material/FormControlLabel";
import Skeleton from "@mui/material/Skeleton";
import Switch from "@mui/material/Switch";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { Navigate } from "react-router-dom";
import { PageHeader } from "@/components/page-header";
import { useAuth } from "@/hooks/use-auth";
import { usePermissions } from "@/hooks/use-permissions";
import { useSaveSystemSettings, useStorageUsage, useSystemSettings } from "@/hooks/use-system-settings";
import { formatBytes } from "@/lib/format-bytes";
import { reportHttpError } from "@/lib/report-error";
import { ArtistNamesCard } from "@/pages/admin/artist-names-card";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { LoadError } from "@/pages/admin/tts/load-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { SystemSettings } from "@/types/stats";

const KINDS = ["play_history", "listener_stats", "recordings", "audit_log", "logs"] as const;
type Kind = (typeof KINDS)[number];

const SETTINGS = {
  play_history: "play_history_days",
  listener_stats: "listener_stats_days",
  recordings: "recordings_days",
  audit_log: "audit_log_days",
  logs: "log_days",
} as const satisfies Record<Kind, keyof SystemSettings>;

const MAX_DAYS = 36_500;
/** Offered when "keep forever" is switched off. */
const SUGGESTED_DAYS: Record<Kind, number> = {
  play_history: 365,
  listener_stats: 90,
  recordings: 30,
  audit_log: 365,
  logs: 14,
};

interface Period {
  forever: boolean;
  days: string;
}
type Draft = Record<Kind, Period>;

function toPeriod(kind: Kind, days: number): Period {
  return { forever: days === 0, days: String(days || SUGGESTED_DAYS[kind]) };
}

function toDraft(settings: SystemSettings): Draft {
  return {
    play_history: toPeriod("play_history", settings.play_history_days),
    listener_stats: toPeriod("listener_stats", settings.listener_stats_days),
    recordings: toPeriod("recordings", settings.recordings_days),
    audit_log: toPeriod("audit_log", settings.audit_log_days),
    logs: toPeriod("logs", settings.log_days),
  };
}

const toDays = ({ forever, days }: Period) => (forever ? 0 : Number(days));

function toSettings(draft: Draft): SystemSettings {
  return {
    play_history_days: toDays(draft.play_history),
    listener_stats_days: toDays(draft.listener_stats),
    recordings_days: toDays(draft.recordings),
    audit_log_days: toDays(draft.audit_log),
    log_days: toDays(draft.logs),
  };
}

function isValid({ forever, days }: Period) {
  return forever || (/^\d+$/.test(days) && Number(days) >= 1 && Number(days) <= MAX_DAYS);
}

function isShorter(next: number, current: number) {
  return next !== 0 && (current === 0 || next < current);
}

function Usage({ kind }: { kind: Kind }) {
  const { t } = useTranslation("system");
  const { data, isError } = useStorageUsage();
  if (isError) return t("usage_unavailable");
  if (!data) return <Skeleton width={160} />;
  const usage = data[kind];
  const size = formatBytes(usage.bytes);
  return "files" in usage
    ? t("usage_files", { count: usage.files, size })
    : t("usage_rows", { count: usage.rows, size });
}

function PeriodField({ kind, period, onChange }: { kind: Kind; period: Period; onChange: (period: Period) => void }) {
  const { t } = useTranslation("system");
  const titleId = useId();
  const valid = isValid(period);
  return (
    <Box
      role="group"
      aria-labelledby={titleId}
      sx={{
        display: "grid",
        gap: { xs: 1.5, md: 3 },
        gridTemplateColumns: { xs: "minmax(0, 1fr)", md: "minmax(0, 1fr) 320px" },
        py: 3,
        borderBottom: 1,
        borderColor: "divider",
        "&:first-of-type": { pt: 0 },
        "&:last-of-type": { pb: 0, borderBottom: 0 },
      }}
    >
      <Box>
        <Typography id={titleId} variant="subtitle1" component="h2" sx={{ fontWeight: 600 }}>
          {t(`${kind}_title`)}
        </Typography>
        <Typography variant="body2" color="text.secondary">
          {t(`${kind}_help`)}
        </Typography>
        <Typography variant="body2" component="div" sx={{ mt: 1 }}>
          <Usage kind={kind} />
        </Typography>
      </Box>
      <Box>
        <FormControlLabel
          control={
            <Switch checked={period.forever} onChange={(e) => onChange({ ...period, forever: e.target.checked })} />
          }
          label={t("forever")}
        />
        {!period.forever && (
          <TextField
            fullWidth
            size="small"
            type="number"
            label={t("days")}
            value={period.days}
            onChange={(e) => onChange({ ...period, days: e.target.value })}
            error={!valid}
            helperText={valid ? undefined : t("days_invalid", { max: MAX_DAYS })}
            slotProps={{ htmlInput: { min: 1, max: MAX_DAYS } }}
            sx={{ mt: 1 }}
          />
        )}
      </Box>
    </Box>
  );
}

function RetentionForm({ settings }: { settings: SystemSettings }) {
  const { t } = useTranslation(["system", "common"]);
  const { showError, showSnackbar } = useSnackbar();
  const save = useSaveSystemSettings();
  const [draft, setDraft] = useState(() => toDraft(settings));
  const [confirming, setConfirming] = useState(false);

  const next = toSettings(draft);
  const dirty = KINDS.some((kind) => next[SETTINGS[kind]] !== settings[SETTINGS[kind]]);
  const shortened = KINDS.filter((kind) => isShorter(next[SETTINGS[kind]], settings[SETTINGS[kind]]));

  const handleSave = () =>
    save.mutate(next, {
      onSuccess: (saved) => {
        setDraft(toDraft(saved));
        showSnackbar(t("saved"), "success");
      },
      onError: (error) => reportHttpError(showError, error, "Failed to save system settings"),
      onSettled: () => setConfirming(false),
    });

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3, maxWidth: 900 }}>
      <Card variant="outlined" sx={{ borderRadius: 3 }}>
        <CardContent sx={{ p: { xs: 2, sm: 4 }, "&:last-child": { pb: { xs: 2, sm: 4 } } }}>
          {KINDS.map((kind) => (
            <PeriodField
              key={kind}
              kind={kind}
              period={draft[kind]}
              onChange={(period) => setDraft((previous) => ({ ...previous, [kind]: period }))}
            />
          ))}
        </CardContent>
      </Card>

      <Box>
        <Button
          variant="contained"
          startIcon={<Save />}
          onClick={shortened.length > 0 ? () => setConfirming(true) : handleSave}
          disabled={!dirty || !KINDS.every((kind) => isValid(draft[kind])) || save.isPending}
        >
          {t(save.isPending ? "common:saving" : "common:save")}
        </Button>
      </Box>

      {confirming && (
        <ConfirmDialog
          title={t("confirm_title")}
          message={t("confirm_message")}
          confirmLabel={t("confirm_button")}
          pending={save.isPending}
          onConfirm={handleSave}
          onClose={() => setConfirming(false)}
        >
          <Box component="ul" sx={{ m: 0, pl: 3 }}>
            {shortened.map((kind) => (
              <li key={kind}>{t(`confirm_${kind}`, { count: next[SETTINGS[kind]] })}</li>
            ))}
          </Box>
        </ConfirmDialog>
      )}
    </Box>
  );
}

export function AdminSettingsPage() {
  const { t } = useTranslation("system");
  const { user } = useAuth();
  const { can, isAdmin } = usePermissions();

  if (!user) return null;
  if (!can("system.settings")) return <Navigate to="/" replace />;

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3 }}>
      <PageHeader title={t("title")} subtitle={t("subtitle")} />
      <Retention />
      {isAdmin && <ArtistNamesCard />}
    </Box>
  );
}

function Retention() {
  const { data, error, refetch } = useSystemSettings();
  if (data) return <RetentionForm settings={data} />;
  return error ? <LoadError error={error} onRetry={refetch} /> : <Skeleton variant="rounded" height={400} />;
}
