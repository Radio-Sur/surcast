import Add from "@mui/icons-material/Add";
import Delete from "@mui/icons-material/Delete";
import Edit from "@mui/icons-material/Edit";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import IconButton from "@mui/material/IconButton";
import Skeleton from "@mui/material/Skeleton";
import Switch from "@mui/material/Switch";
import Typography from "@mui/material/Typography";
import { type ReactNode, useState } from "react";
import { useTranslation } from "react-i18next";
import { RowActionsMenu } from "@/components/row-actions-menu";
import { ValidityChip } from "@/components/validity-chip";
import { useIsMobile } from "@/hooks/use-is-mobile";
import { serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Playlist } from "@/types";
import type { RuleSettings } from "@/types/blocks";
import { ruleData } from "./rule-form";
import { TabCard } from "./tab-card";
import { useRuleSummary } from "./use-rule-summary";

interface Rule extends RuleSettings {
  id: string;
  station_id: string;
  created_at: string;
  updated_at: string;
}

interface Callbacks {
  onSuccess?: () => void;
  onError: (error: unknown) => void;
}

/** The rules of a station, for TTS or for jingles. */
export function RuleList<R extends Rule>({
  query: { data: rules, error },
  playlists,
  save,
  remove,
  texts,
  icon,
  addDisabled = false,
  fallbackName,
  details,
  warning,
  renderDialog,
}: {
  query: { data: R[] | undefined; error: unknown };
  playlists: Playlist[];
  save: {
    isPending: boolean;
    variables?: { id?: string; data: { enabled: boolean } };
    mutate: (request: { id: string; data: ReturnType<typeof ruleData<R>> }, callbacks: Callbacks) => void;
  };
  remove: { isPending: boolean; mutate: (id: string, callbacks: Callbacks) => void };
  texts: { title: string; hint: string; empty: string; emptyHint: string; deleteMessage: (name: string) => string };
  icon: ReactNode;
  addDisabled?: boolean;
  /** What a rule without a name is called. */
  fallbackName: (rule: R) => string;
  details: (rule: R) => string;
  /** Why a rule has no effect. */
  warning?: (rule: R) => string | null;
  /** `null` creates a new rule. */
  renderDialog: (rule: R | null, onClose: () => void) => ReactNode;
}) {
  const { t } = useTranslation(["tts-rules", "common"]);
  const { showError } = useSnackbar();
  const isMobile = useIsMobile("sm");
  const summarize = useRuleSummary(playlists);
  const [editing, setEditing] = useState<R | "new" | null>(null);
  const [deleting, setDeleting] = useState<R | null>(null);
  const nameOf = (rule: R) => rule.name || fallbackName(rule);

  const setEnabled = (rule: R, enabled: boolean) =>
    save.mutate(
      { id: rule.id, data: { ...ruleData(rule), enabled } },
      { onError: (err) => reportHttpError(showError, err, "Failed to save the rule") },
    );

  const handleDelete = (rule: R) =>
    remove.mutate(rule.id, {
      onSuccess: () => setDeleting(null),
      onError: (err) => reportHttpError(showError, err, "Failed to delete the rule"),
    });

  const renderDuck = ({ mode, duck, duck_db }: R) =>
    mode !== "insert" && ` · ${!duck || duck_db === 0 ? t("summary_duck_none") : t("summary_duck", { db: -duck_db })}`;

  const renderRule = (rule: R) => {
    const name = nameOf(rule);
    const saving = save.isPending && save.variables?.id === rule.id;
    return (
      <Box
        component="li"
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
          checked={saving ? !!save.variables?.data.enabled : rule.enabled}
          disabled={save.isPending}
          onChange={(e) => setEnabled(rule, e.target.checked)}
          slotProps={{ input: { "aria-label": t("rule_enabled", { name }) } }}
          sx={{ flexShrink: 0 }}
        />
        <Box sx={{ flex: 1, minWidth: 0, overflowWrap: "anywhere", opacity: rule.enabled ? 1 : 0.6 }}>
          <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
            <Typography variant="body2" sx={{ fontWeight: 600 }}>
              {name}
            </Typography>
            <ValidityChip dates={rule} />
          </Box>
          <Typography variant="body2">{summarize(rule)}</Typography>
          <Typography variant="caption" color="text.secondary" component="div">
            {details(rule)}
            {renderDuck(rule)}
          </Typography>
          {warning?.(rule) && (
            <Typography variant="caption" component="div" sx={{ color: "warning.main" }}>
              {warning(rule)}
            </Typography>
          )}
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
            <IconButton size="small" aria-label={t("rule_edit_named", { name })} onClick={() => setEditing(rule)}>
              <Edit fontSize="small" />
            </IconButton>
            <IconButton
              size="small"
              color="error"
              aria-label={t("rule_delete_named", { name })}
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
    <TabCard
      title={texts.title}
      hint={texts.hint}
      action={
        <Button
          size="small"
          startIcon={<Add />}
          variant="contained"
          disabled={addDisabled}
          onClick={() => setEditing("new")}
        >
          {t("rule_add")}
        </Button>
      }
    >
      {!rules ? (
        error ? (
          <Alert severity="error">{serverMessage(error)}</Alert>
        ) : (
          <Skeleton variant="rounded" height={80} />
        )
      ) : rules.length > 0 ? (
        <Box component="ul" sx={{ display: "flex", flexDirection: "column", gap: 1, m: 0, p: 0, listStyle: "none" }}>
          {rules.map(renderRule)}
        </Box>
      ) : (
        <Box sx={{ py: 6, textAlign: "center", color: "text.secondary", "& svg": { fontSize: 48, opacity: 0.3 } }}>
          {icon}
          <Typography sx={{ mt: 1 }}>{texts.empty}</Typography>
          <Typography variant="body2">{texts.emptyHint}</Typography>
        </Box>
      )}

      {editing && renderDialog(editing === "new" ? null : editing, () => setEditing(null))}

      {deleting && (
        <ConfirmDialog
          title={t("delete_title")}
          message={texts.deleteMessage(nameOf(deleting))}
          confirmLabel={remove.isPending ? t("common:deleting") : t("common:delete")}
          pending={remove.isPending}
          onConfirm={() => handleDelete(deleting)}
          onClose={() => setDeleting(null)}
        />
      )}
    </TabCard>
  );
}
