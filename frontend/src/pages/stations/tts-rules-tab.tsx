import Add from "@mui/icons-material/Add";
import Delete from "@mui/icons-material/Delete";
import Edit from "@mui/icons-material/Edit";
import RecordVoiceOver from "@mui/icons-material/RecordVoiceOver";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogContentText from "@mui/material/DialogContentText";
import DialogTitle from "@mui/material/DialogTitle";
import IconButton from "@mui/material/IconButton";
import Skeleton from "@mui/material/Skeleton";
import Switch from "@mui/material/Switch";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { RowActionsMenu } from "@/components/row-actions-menu";
import { useIsMobile } from "@/hooks/use-is-mobile";
import { useDeleteTtsRule, useSaveTtsRule, useTtsRules, useTtsTemplateOptions } from "@/hooks/use-tts";
import { serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Playlist } from "@/types";
import type { TtsRule } from "@/types/tts";
import { TtsRuleDialog } from "./tts-rule-dialog";
import { useRuleSummary } from "./use-rule-summary";

export function TtsRulesTab({ stationId, playlists }: { stationId: string; playlists: Playlist[] }) {
  const { t } = useTranslation();
  const { showError } = useSnackbar();
  const isMobile = useIsMobile("sm");
  const { data: rules, isError, error } = useTtsRules(stationId);
  const { data: templates } = useTtsTemplateOptions(stationId);
  const saveRule = useSaveTtsRule(stationId);
  const deleteRule = useDeleteTtsRule(stationId);
  const summarize = useRuleSummary(playlists);
  const [editing, setEditing] = useState<TtsRule | "new" | null>(null);
  const [deleting, setDeleting] = useState<TtsRule | null>(null);

  const templateName = (rule: TtsRule) => templates?.find((template) => template.id === rule.template_id)?.name ?? "…";
  const ruleName = (rule: TtsRule) => rule.name || templateName(rule);

  const setEnabled = (rule: TtsRule, enabled: boolean) => {
    const { id, station_id: _station, created_at: _created, updated_at: _updated, ...data } = rule;
    saveRule.mutate(
      { id, data: { ...data, enabled } },
      { onError: (err) => reportHttpError(showError, err, "Failed to save the TTS rule") },
    );
  };

  const handleDelete = () => {
    if (!deleting) return;
    deleteRule.mutate(deleting.id, {
      onSuccess: () => setDeleting(null),
      onError: (err) => reportHttpError(showError, err, "Failed to delete the TTS rule"),
    });
  };

  const renderRule = (rule: TtsRule) => {
    const name = ruleName(rule);
    const saving = saveRule.isPending && saveRule.variables.id === rule.id;
    return (
      <Box
        key={rule.id}
        sx={{
          display: "flex",
          alignItems: "center",
          gap: { xs: 0.5, sm: 1.5 },
          px: { xs: 0.5, sm: 1.5 },
          py: 1.25,
          border: 1,
          borderColor: "divider",
          borderRadius: 2,
        }}
      >
        <Switch
          checked={saving ? saveRule.variables.data.enabled : rule.enabled}
          disabled={saveRule.isPending}
          onChange={(e) => setEnabled(rule, e.target.checked)}
          slotProps={{ input: { "aria-label": t("tts-rules:rule_enabled", { name }) } }}
          sx={{ flexShrink: 0 }}
        />
        <Box sx={{ flex: 1, minWidth: 0, overflowWrap: "anywhere", opacity: rule.enabled ? 1 : 0.6 }}>
          <Typography variant="body2" sx={{ fontWeight: 600 }}>
            {name}
          </Typography>
          <Typography variant="body2">{summarize(rule)}</Typography>
          <Typography variant="caption" color="text.secondary">
            {t("tts-rules:rule_details", {
              template: templateName(rule),
              pregenerate:
                rule.pregenerate === "songs_ahead"
                  ? t("tts-rules:summary_pregenerate_songs_ahead", { count: rule.pregenerate_songs })
                  : t(`tts-rules:summary_pregenerate_${rule.pregenerate}`),
            })}
          </Typography>
        </Box>
        {isMobile ? (
          <RowActionsMenu
            actions={[
              { label: t("common:edit"), icon: <Edit fontSize="small" />, onClick: () => setEditing(rule) },
              {
                label: t("common:delete"),
                icon: <Delete fontSize="small" />,
                destructive: true,
                onClick: () => setDeleting(rule),
              },
            ]}
          />
        ) : (
          <>
            <IconButton
              size="small"
              aria-label={t("tts-rules:rule_edit_named", { name })}
              onClick={() => setEditing(rule)}
            >
              <Edit fontSize="small" />
            </IconButton>
            <IconButton
              size="small"
              color="error"
              aria-label={t("tts-rules:rule_delete_named", { name })}
              onClick={() => setDeleting(rule)}
            >
              <Delete fontSize="small" />
            </IconButton>
          </>
        )}
      </Box>
    );
  };

  return (
    <Card variant="outlined" sx={{ borderRadius: 3 }}>
      <CardContent sx={{ p: { xs: 1.5, sm: 4 }, "&:last-child": { pb: { xs: 1.5, sm: 4 } } }}>
        <Box
          sx={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            mb: 1,
            flexWrap: "wrap",
            gap: 1.5,
          }}
        >
          <Typography variant="h6">{t("tts-rules:rules_title")}</Typography>
          <Button size="small" startIcon={<Add />} variant="contained" onClick={() => setEditing("new")}>
            {t("tts-rules:rule_add")}
          </Button>
        </Box>
        <Typography variant="body2" color="text.secondary" sx={{ mb: 2 }}>
          {t("tts-rules:rules_hint")}
        </Typography>

        {isError ? (
          <Alert severity="error">{serverMessage(error)}</Alert>
        ) : !rules ? (
          <Skeleton variant="rounded" height={80} />
        ) : rules.length > 0 ? (
          <Box sx={{ display: "flex", flexDirection: "column", gap: 1 }}>{rules.map(renderRule)}</Box>
        ) : (
          <Box sx={{ py: 6, textAlign: "center", color: "text.secondary" }}>
            <RecordVoiceOver sx={{ fontSize: 48, mb: 1, opacity: 0.3 }} />
            <Typography>{t("tts-rules:rules_empty")}</Typography>
            <Typography variant="body2">{t("tts-rules:rules_empty_hint")}</Typography>
          </Box>
        )}

        {editing && (
          <TtsRuleDialog
            stationId={stationId}
            playlists={playlists}
            rule={editing === "new" ? null : editing}
            onClose={() => setEditing(null)}
          />
        )}

        {deleting && (
          <Dialog open onClose={() => setDeleting(null)}>
            <DialogTitle>{t("tts-rules:delete_title")}</DialogTitle>
            <DialogContent>
              <DialogContentText>{t("tts-rules:delete_message", { name: ruleName(deleting) })}</DialogContentText>
            </DialogContent>
            <DialogActions>
              <Button onClick={() => setDeleting(null)}>{t("common:cancel")}</Button>
              <Button color="error" disabled={deleteRule.isPending} onClick={handleDelete}>
                {deleteRule.isPending ? t("common:deleting") : t("common:delete")}
              </Button>
            </DialogActions>
          </Dialog>
        )}
      </CardContent>
    </Card>
  );
}
