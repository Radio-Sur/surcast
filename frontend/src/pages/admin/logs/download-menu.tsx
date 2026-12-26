import Download from "@mui/icons-material/Download";
import Button from "@mui/material/Button";
import ListItemText from "@mui/material/ListItemText";
import Menu from "@mui/material/Menu";
import MenuItem from "@mui/material/MenuItem";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useDownloadLog, useLogDays } from "@/hooks/use-logs";
import { formatBytes } from "@/lib/format-bytes";
import { reportHttpError } from "@/lib/report-error";
import { saveBlob } from "@/lib/save-blob";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { LogSource } from "@/types/logs";

/** One file per day. */
export function DownloadMenu({ source }: { source: LogSource }) {
  const { t, i18n } = useTranslation("logs");
  const { showError } = useSnackbar();
  const [anchor, setAnchor] = useState<HTMLElement | null>(null);
  const { data, refetch } = useLogDays();
  const download = useDownloadLog();
  const days = data?.days.filter((day) => day.source === source) ?? [];

  const save = (date: string) => {
    setAnchor(null);
    download.mutate(
      { source, date },
      {
        onSuccess: (file) => saveBlob(file, `surcast-${source}-${date}.jsonl`),
        onError: (error) => reportHttpError(showError, error, "Failed to download a log"),
      },
    );
  };

  return (
    <>
      <Button
        variant="outlined"
        size="small"
        startIcon={<Download />}
        aria-haspopup="menu"
        loading={download.isPending}
        loadingPosition="start"
        onClick={(event) => {
          setAnchor(event.currentTarget);
          void refetch();
        }}
      >
        {t("download")}
      </Button>
      <Menu
        anchorEl={anchor}
        open={anchor !== null}
        onClose={() => setAnchor(null)}
        slotProps={{ paper: { sx: { maxHeight: 400 } } }}
      >
        {days.length === 0 && <MenuItem disabled>{t("download_empty")}</MenuItem>}
        {days.map(({ date, bytes }) => (
          <MenuItem key={date} onClick={() => save(date)}>
            <ListItemText
              // The day of the server, not an instant.
              primary={new Date(`${date}T00:00`).toLocaleDateString(i18n.language, { dateStyle: "long" })}
              secondary={formatBytes(bytes)}
            />
          </MenuItem>
        ))}
      </Menu>
    </>
  );
}
