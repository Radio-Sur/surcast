import Add from "@mui/icons-material/Add";
import ContentCopy from "@mui/icons-material/ContentCopy";
import Delete from "@mui/icons-material/Delete";
import Edit from "@mui/icons-material/Edit";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogContentText from "@mui/material/DialogContentText";
import DialogTitle from "@mui/material/DialogTitle";
import IconButton from "@mui/material/IconButton";
import Skeleton from "@mui/material/Skeleton";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { RowActionsMenu } from "@/components/row-actions-menu";
import { useClocks, useDeleteClock } from "@/hooks/use-auto-dj";
import { useIsMobile } from "@/hooks/use-is-mobile";
import { useJingleSets } from "@/hooks/use-jingles";
import { serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Playlist } from "@/types";
import type { Clock } from "@/types/auto-dj";
import { ClockDialog, type ClockDraft } from "./clock-dialog";
import { ClockRound } from "./clock-round";
import { useClockUses } from "./use-clock-uses";

function DeleteClockDialog({
  stationId,
  clock,
  uses,
  onClose,
}: {
  stationId: string;
  clock: Clock;
  uses: string[];
  onClose: () => void;
}) {
  const { t } = useTranslation(["auto-dj", "common"]);
  const { showError } = useSnackbar();
  const deleteClock = useDeleteClock(stationId);
  const used = uses.length > 0;

  const handleDelete = () =>
    deleteClock.mutate(clock.id, {
      onSuccess: onClose,
      onError: (error) => reportHttpError(showError, error, "Failed to delete the clock"),
    });

  return (
    <Dialog open onClose={onClose}>
      <DialogTitle>{t("clock_delete_title")}</DialogTitle>
      <DialogContent>
        <DialogContentText>
          {t(used ? "clock_delete_used" : "clock_delete_message", { name: clock.name })}
        </DialogContentText>
        {used && (
          <Box component="ul" sx={{ mb: 0, pl: 3 }}>
            {uses.map((use, index) => (
              <li key={index}>{use}</li>
            ))}
          </Box>
        )}
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>{t(used ? "common:close" : "common:cancel")}</Button>
        {!used && (
          <Button color="error" disabled={deleteClock.isPending} onClick={handleDelete}>
            {t(deleteClock.isPending ? "common:deleting" : "common:delete")}
          </Button>
        )}
      </DialogActions>
    </Dialog>
  );
}

export function ClocksSection({ stationId, playlists }: { stationId: string; playlists: Playlist[] }) {
  const { t } = useTranslation(["auto-dj", "common"]);
  const isMobile = useIsMobile("sm");
  const { data: clocks, isError, error } = useClocks(stationId);
  const { data: jingleSets = [] } = useJingleSets(stationId);
  const usesOf = useClockUses(stationId);
  const [editing, setEditing] = useState<{ id?: string; initial: ClockDraft } | null>(null);
  const [deleting, setDeleting] = useState<Clock | null>(null);

  const renderClock = (clock: Clock) => {
    const { id, name, items } = clock;
    const uses = usesOf(id);
    const names = items.map((item) => item.playlist_name ?? item.jingle_set_name ?? t(`item_${item.source_type}`));
    const actions = [
      {
        label: t("common:edit"),
        named: t("edit_named", { name }),
        icon: <Edit fontSize="small" />,
        onClick: () => setEditing({ id, initial: clock }),
      },
      {
        label: t("clock_duplicate"),
        named: t("duplicate_named", { name }),
        icon: <ContentCopy fontSize="small" />,
        onClick: () => setEditing({ initial: { name: t("clock_copy_name", { name }).slice(0, 255), items } }),
      },
      {
        label: t("common:delete"),
        named: t("delete_named", { name }),
        icon: <Delete fontSize="small" />,
        destructive: true,
        onClick: () => setDeleting(clock),
      },
    ];
    return (
      <Box
        key={id}
        component="li"
        sx={{ px: 1.5, py: 1.25, border: 1, borderColor: "divider", borderRadius: 2, overflowWrap: "anywhere" }}
      >
        <Box sx={{ display: "flex", alignItems: "center", gap: 0.5 }}>
          <Typography variant="body2" sx={{ flex: 1, minWidth: 0, fontWeight: 600 }}>
            {name}
          </Typography>
          {isMobile ? (
            <RowActionsMenu actions={actions} />
          ) : (
            actions.map(({ named, icon, destructive, onClick }) => (
              <IconButton
                key={named}
                size="small"
                color={destructive ? "error" : "default"}
                aria-label={named}
                onClick={onClick}
              >
                {icon}
              </IconButton>
            ))
          )}
        </Box>
        <Typography variant="body2" sx={{ mb: 0.75 }}>
          {items.map((item, index) => (item.count > 1 ? `${item.count} × ${names[index]}` : names[index])).join(" → ")}
        </Typography>
        <ClockRound items={items} names={names} playlists={playlists} jingleSets={jingleSets} />
        <Typography variant="caption" component="div" color="text.secondary">
          {uses.length > 0 ? t("clock_used", { uses: uses.join(", ") }) : t("clock_unused")}
        </Typography>
      </Box>
    );
  };

  return (
    <Box component="section" aria-label={t("clocks_title")}>
      <Box sx={{ display: "flex", alignItems: "center", justifyContent: "space-between", flexWrap: "wrap", gap: 1 }}>
        <Typography variant="h6">{t("clocks_title")}</Typography>
        <Button
          size="small"
          variant="contained"
          startIcon={<Add />}
          onClick={() => setEditing({ initial: { name: "", items: [] } })}
        >
          {t("clock_add")}
        </Button>
      </Box>
      <Typography variant="body2" color="text.secondary" sx={{ my: 1 }}>
        {t("clocks_hint")}
      </Typography>

      {isError ? (
        <Alert severity="error">{serverMessage(error)}</Alert>
      ) : !clocks ? (
        <Skeleton variant="rounded" height={80} />
      ) : clocks.length > 0 ? (
        <Box component="ul" sx={{ listStyle: "none", m: 0, p: 0, display: "flex", flexDirection: "column", gap: 1 }}>
          {clocks.map(renderClock)}
        </Box>
      ) : (
        <Box sx={{ py: 3, textAlign: "center", color: "text.secondary" }}>
          <Typography>{t("clocks_empty")}</Typography>
          <Typography variant="body2">{t("clocks_empty_hint")}</Typography>
        </Box>
      )}

      {editing && (
        <ClockDialog
          stationId={stationId}
          playlists={playlists}
          jingleSets={jingleSets}
          {...editing}
          onClose={() => setEditing(null)}
        />
      )}
      {deleting && (
        <DeleteClockDialog
          stationId={stationId}
          clock={deleting}
          uses={usesOf(deleting.id)}
          onClose={() => setDeleting(null)}
        />
      )}
    </Box>
  );
}
