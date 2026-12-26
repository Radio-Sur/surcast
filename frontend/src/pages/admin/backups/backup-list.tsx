import Backup from "@mui/icons-material/Backup";
import Delete from "@mui/icons-material/Delete";
import Download from "@mui/icons-material/Download";
import Restore from "@mui/icons-material/Restore";
import Box from "@mui/material/Box";
import Chip from "@mui/material/Chip";
import IconButton from "@mui/material/IconButton";
import Tooltip from "@mui/material/Tooltip";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { useAuth } from "@/hooks/use-auth";
import { formatAge } from "@/lib/format-age";
import { formatBytes } from "@/lib/format-bytes";
import { formatDateTime } from "@/lib/format-date-time";
import { backupUrl } from "@/lib/services/backups";
import type { Backup as BackupFile } from "@/types/backups";

function BackupRow({
  backup,
  disabled,
  onRestore,
  onDelete,
}: {
  backup: BackupFile;
  disabled: boolean;
  onRestore: () => void;
  onDelete: () => void;
}) {
  const { t, i18n } = useTranslation("backups");
  const { token } = useAuth();
  const { file_name: name, created_at, bytes, trigger, includes_music, includes_recordings, restorable } = backup;
  const contents = [
    t("contents_database"),
    includes_music && t("contents_music"),
    includes_recordings && t("contents_recordings"),
  ].filter(Boolean);
  const label = (action: "download" | "restore" | "delete") => t("action_for", { action: t(action), name });

  return (
    <Box
      component="li"
      sx={{
        display: "flex",
        alignItems: "center",
        flexWrap: "wrap",
        gap: 1,
        px: { xs: 1, sm: 2 },
        py: 1.25,
        border: 1,
        borderColor: "divider",
        borderRadius: 2,
      }}
    >
      <Box sx={{ flex: "1 1 220px", minWidth: 0, overflowWrap: "anywhere" }}>
        <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
          <Typography variant="body2" sx={{ fontWeight: 600 }}>
            {formatDateTime(created_at, i18n.language)}
          </Typography>
          <Typography variant="body2" color="text.secondary">
            {formatAge(created_at, i18n.language)}
          </Typography>
          {trigger && <Chip size="small" variant="outlined" label={t(`trigger_${trigger}`)} />}
          {!restorable && <Chip size="small" color="warning" label={t("not_restorable")} />}
        </Box>
        <Typography variant="body2" color="text.secondary">
          {/* The contents of an unreadable file are not known. */}
          {[formatBytes(bytes), trigger && contents.join(", ")].filter(Boolean).join(" · ")}
        </Typography>
        <Typography variant="caption" color="text.secondary">
          {name}
        </Typography>
      </Box>
      <Box sx={{ display: "flex", ml: "auto" }}>
        <Tooltip title={t("download")}>
          <IconButton component="a" href={backupUrl(name, token)} download={name} aria-label={label("download")}>
            <Download />
          </IconButton>
        </Tooltip>
        <Tooltip title={t("restore")}>
          <span>
            <IconButton
              color="primary"
              aria-label={label("restore")}
              disabled={disabled || !restorable}
              onClick={onRestore}
            >
              <Restore />
            </IconButton>
          </span>
        </Tooltip>
        <Tooltip title={t("delete")}>
          <IconButton color="error" aria-label={label("delete")} onClick={onDelete}>
            <Delete />
          </IconButton>
        </Tooltip>
      </Box>
    </Box>
  );
}

export function BackupList({
  backups,
  disabled,
  onRestore,
  onDelete,
}: {
  backups: BackupFile[];
  /** While a backup is being made. */
  disabled: boolean;
  onRestore: (backup: BackupFile) => void;
  onDelete: (backup: BackupFile) => void;
}) {
  const { t } = useTranslation("backups");
  if (backups.length === 0) {
    return (
      <Box sx={{ py: 6, textAlign: "center", color: "text.secondary" }}>
        <Backup sx={{ fontSize: 48, mb: 1, opacity: 0.3 }} />
        <Typography>{t("empty")}</Typography>
      </Box>
    );
  }
  return (
    <Box component="ul" sx={{ display: "flex", flexDirection: "column", gap: 1, m: 0, p: 0, listStyle: "none" }}>
      {backups.map((backup) => (
        <BackupRow
          key={backup.file_name}
          backup={backup}
          disabled={disabled}
          onRestore={() => onRestore(backup)}
          onDelete={() => onDelete(backup)}
        />
      ))}
    </Box>
  );
}
