import Delete from "@mui/icons-material/Delete";
import FolderZip from "@mui/icons-material/FolderZip";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Chip, { type ChipProps } from "@mui/material/Chip";
import IconButton from "@mui/material/IconButton";
import Tooltip from "@mui/material/Tooltip";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { CopyButton } from "@/components/copy-button";
import { ErrorCode, errorMessage } from "@/lib/error-codes";
import { formatBytes } from "@/lib/format-bytes";
import { formatDateTime } from "@/lib/format-date-time";
import type { AzuracastArchive } from "@/types/azuracast";

const STATE_COLORS: Record<AzuracastArchive["state"], ChipProps["color"]> = {
  reading: "info",
  ready: "success",
  unusable: "error",
};

function ArchiveRow({
  archive: { file_name: name, bytes, modified_at, state, error, error_code },
  importing,
  onChoose,
  onDelete,
}: {
  archive: AzuracastArchive;
  importing: string | null;
  onChoose: () => void;
  onDelete: () => void;
}) {
  const { t, i18n } = useTranslation("azuracast");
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
      <Box sx={{ flex: "1 1 260px", minWidth: 0, overflowWrap: "anywhere" }}>
        <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
          <Typography variant="body2" sx={{ fontWeight: 600 }}>
            {name}
          </Typography>
          <Chip size="small" variant="outlined" color={STATE_COLORS[state]} label={t(`state_${state}`)} />
        </Box>
        <Typography variant="body2" color="text.secondary">
          {formatBytes(bytes)} · {formatDateTime(modified_at, i18n.language)}
        </Typography>
        {state === "reading" && (
          <Typography variant="body2" color="text.secondary">
            {t("reading_hint")}
          </Typography>
        )}
        {state === "unusable" && (
          <Typography variant="body2" color="error">
            {errorMessage(error_code, ErrorCode.AZURACAST_INVALID)} {error && <CopyButton text={error} />}
          </Typography>
        )}
      </Box>
      <Box sx={{ display: "flex", alignItems: "center", gap: 1, ml: "auto" }}>
        {state !== "unusable" && (
          <Button
            variant="contained"
            size="small"
            aria-label={t("action_for", { action: t("choose"), name })}
            disabled={state !== "ready" || importing !== null}
            onClick={onChoose}
          >
            {t("choose")}
          </Button>
        )}
        <Tooltip title={t("delete")}>
          <span>
            <IconButton
              color="error"
              aria-label={t("action_for", { action: t("delete"), name })}
              disabled={importing === name}
              onClick={onDelete}
            >
              <Delete />
            </IconButton>
          </span>
        </Tooltip>
      </Box>
    </Box>
  );
}

export function ArchiveList({
  archives,
  importing,
  onChoose,
  onDelete,
}: {
  archives: AzuracastArchive[];
  /** Name of the archive that is being imported. */
  importing: string | null;
  onChoose: (archive: AzuracastArchive) => void;
  onDelete: (archive: AzuracastArchive) => void;
}) {
  const { t } = useTranslation("azuracast");
  if (archives.length === 0) {
    return (
      <Box sx={{ py: 6, textAlign: "center", color: "text.secondary" }}>
        <FolderZip sx={{ fontSize: 48, mb: 1, opacity: 0.3 }} />
        <Typography>{t("empty")}</Typography>
      </Box>
    );
  }
  return (
    <>
      <Typography variant="body2" color="text.secondary" sx={{ mb: 2 }}>
        {t("passwords_hint")}
      </Typography>
      <Box component="ul" sx={{ display: "flex", flexDirection: "column", gap: 1, m: 0, p: 0, listStyle: "none" }}>
        {archives.map((archive) => (
          <ArchiveRow
            key={archive.file_name}
            archive={archive}
            importing={importing}
            onChoose={() => onChoose(archive)}
            onDelete={() => onDelete(archive)}
          />
        ))}
      </Box>
    </>
  );
}
