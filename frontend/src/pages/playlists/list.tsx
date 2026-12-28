import Add from "@mui/icons-material/Add";
import Delete from "@mui/icons-material/Delete";
import PlaylistPlay from "@mui/icons-material/PlaylistPlay";
import Visibility from "@mui/icons-material/Visibility";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import IconButton from "@mui/material/IconButton";
import Paper from "@mui/material/Paper";
import Skeleton from "@mui/material/Skeleton";
import Table from "@mui/material/Table";
import TableBody from "@mui/material/TableBody";
import TableCell from "@mui/material/TableCell";
import TableContainer from "@mui/material/TableContainer";
import TableHead from "@mui/material/TableHead";
import TableRow from "@mui/material/TableRow";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router-dom";
import { ErrorDetails } from "@/components/error-details";
import { MobileList } from "@/components/mobile-list";
import { PageHeader } from "@/components/page-header";
import { RowActionsMenu } from "@/components/row-actions-menu";
import { useIsMobile } from "@/hooks/use-is-mobile";
import { usePermissions } from "@/hooks/use-permissions";
import { useCreatePlaylist, useDeletePlaylist, usePlaylists, usePlaylistUsage } from "@/hooks/use-playlists";
import { isHttpError, serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Playlist, PlaylistMode } from "@/types";
import { ChartChip, PlaylistModeField } from "./playlist-mode";
import { PlaylistUsageWarning } from "./playlist-usage";
import { changedRecording, NO_RECORDING, PlaylistRecordingFields } from "./recording-fields";

export function PlaylistsListPage() {
  const { t } = useTranslation();
  const { showError } = useSnackbar();
  const { can } = usePermissions();
  const canCreate = can("playlists.create");
  const { data: playlists, isLoading, isError, error } = usePlaylists();
  const createPlaylist = useCreatePlaylist();
  const deletePlaylist = useDeletePlaylist();
  const navigate = useNavigate();
  const isMobile = useIsMobile();
  const [createOpen, setCreateOpen] = useState(false);
  const [newName, setNewName] = useState("");
  const [newDesc, setNewDesc] = useState("");
  const [newMode, setNewMode] = useState<PlaylistMode>("standard");
  const [newRecording, setNewRecording] = useState(NO_RECORDING);
  const [deleteId, setDeleteId] = useState<string | null>(null);
  const usage = usePlaylistUsage(deleteId);

  // Slugs are not unique.
  const pathOf = ({ id, slug }: Playlist) =>
    `/playlists/${slug && playlists?.filter((other) => other.slug === slug).length === 1 ? slug : id}`;
  const playlistToDelete = deleteId ? playlists?.find((p) => p.id === deleteId) : null;

  const handleCreate = async () => {
    if (!newName.trim()) return;
    try {
      await createPlaylist.mutateAsync({
        name: newName.trim(),
        description: newDesc.trim() || undefined,
        mode: newMode,
        ...changedRecording(newRecording, NO_RECORDING),
      });
      setCreateOpen(false);
      setNewName("");
      setNewDesc("");
      setNewMode("standard");
      setNewRecording(NO_RECORDING);
    } catch (err) {
      reportHttpError(showError, err, "Failed to create playlist");
    }
  };

  const handleDelete = async () => {
    if (deleteId) {
      try {
        await deletePlaylist.mutateAsync(deleteId);
        setDeleteId(null);
      } catch (err) {
        reportHttpError(showError, err, "Failed to delete playlist");
      }
    }
  };

  if (isLoading) {
    return (
      <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <Skeleton variant="text" width={200} height={40} />
        <Skeleton variant="rounded" height={300} />
      </Box>
    );
  }

  if (isError) {
    return (
      <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <Alert severity="error">
          {(() => {
            const info = isHttpError(error);
            const server = serverMessage(error);
            return (
              <ErrorDetails
                title={server ?? "Failed to load playlists"}
                details={{ ...info, message: server ?? "Failed to load playlists" }}
              />
            );
          })()}
        </Alert>
      </Box>
    );
  }

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3 }}>
      <PageHeader
        title={t("playlists:title")}
        subtitle={t("playlists:subtitle")}
        actions={
          canCreate && (
            <Button variant="contained" startIcon={<Add />} onClick={() => setCreateOpen(true)}>
              {t("playlists:new")}
            </Button>
          )
        }
      />

      {!playlists || playlists.length === 0 ? (
        <Paper variant="outlined" sx={{ p: 6, textAlign: "center", borderRadius: 3 }}>
          <PlaylistPlay sx={{ fontSize: 48, mb: 1, opacity: 0.3 }} />
          <Typography>{t("playlists:empty")}</Typography>
          {canCreate && (
            <Typography variant="body2" color="text.secondary">
              {t("playlists:empty_hint")}
            </Typography>
          )}
        </Paper>
      ) : isMobile ? (
        <MobileList>
          {playlists.map((p) => (
            <Card
              key={p.id}
              variant="outlined"
              tabIndex={0}
              sx={{ borderRadius: 3, cursor: "pointer" }}
              onClick={() => navigate(pathOf(p))}
              onKeyDown={(e) => {
                if (e.target !== e.currentTarget) return;
                if (e.key === "Enter" || e.key === " ") {
                  e.preventDefault();
                  navigate(pathOf(p));
                }
              }}
            >
              <CardContent sx={{ p: 2, "&:last-child": { pb: 2 }, display: "flex", alignItems: "center", gap: 1 }}>
                <Box sx={{ flex: 1, minWidth: 0 }}>
                  <Typography variant="subtitle1" noWrap sx={{ fontWeight: 600 }}>
                    {p.name}
                  </Typography>
                  <Typography variant="body2" color="text.secondary" noWrap>
                    {p.description || "—"}
                  </Typography>
                  <Box sx={{ display: "flex", alignItems: "center", gap: 1 }}>
                    <Typography variant="caption" color="text.secondary">
                      {t("playlists:table_songs")}: {p.song_count}
                    </Typography>
                    {p.mode === "chart" && <ChartChip />}
                  </Box>
                </Box>
                <RowActionsMenu
                  actions={[
                    {
                      label: t("common:open"),
                      icon: <Visibility fontSize="small" />,
                      onClick: () => navigate(pathOf(p)),
                    },
                    ...(can("playlist.delete", p.id)
                      ? [
                          {
                            label: t("common:delete"),
                            icon: <Delete fontSize="small" />,
                            destructive: true,
                            onClick: () => setDeleteId(p.id),
                          },
                        ]
                      : []),
                  ]}
                />
              </CardContent>
            </Card>
          ))}
        </MobileList>
      ) : (
        <TableContainer
          component={Paper}
          variant="outlined"
          sx={{ borderRadius: 3, "& .MuiTableRow-root:hover": { bgcolor: "action.hover" } }}
        >
          <Table>
            <TableHead>
              <TableRow>
                <TableCell sx={{ pl: 4 }}>{t("playlists:table_name")}</TableCell>
                <TableCell>{t("playlists:table_description")}</TableCell>
                <TableCell align="center">{t("playlists:table_songs")}</TableCell>
                <TableCell align="right" sx={{ pr: 4 }}>
                  {t("playlists:table_actions")}
                </TableCell>
              </TableRow>
            </TableHead>
            <TableBody>
              {playlists.map((p) => (
                <TableRow
                  key={p.id}
                  tabIndex={0}
                  sx={{ cursor: "pointer", "&:hover": { bgcolor: "action.hover" } }}
                  onClick={() => navigate(pathOf(p))}
                  onKeyDown={(e) => {
                    if (e.target !== e.currentTarget) return;
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      navigate(pathOf(p));
                    }
                  }}
                >
                  <TableCell sx={{ pl: 4, fontWeight: 600 }}>
                    <Box sx={{ display: "flex", alignItems: "center", gap: 1 }}>
                      {p.name}
                      {p.mode === "chart" && <ChartChip />}
                    </Box>
                  </TableCell>
                  <TableCell
                    sx={{
                      color: "text.secondary",
                      maxWidth: 300,
                      overflow: "hidden",
                      textOverflow: "ellipsis",
                      whiteSpace: "nowrap",
                    }}
                  >
                    {p.description || "—"}
                  </TableCell>
                  <TableCell align="center">{p.song_count}</TableCell>
                  <TableCell align="right" sx={{ pr: 4 }}>
                    <IconButton
                      size="small"
                      onClick={(e) => {
                        e.stopPropagation();
                        navigate(pathOf(p));
                      }}
                    >
                      <Visibility fontSize="small" />
                    </IconButton>
                    {can("playlist.delete", p.id) && (
                      <IconButton
                        size="small"
                        color="error"
                        onClick={(e) => {
                          e.stopPropagation();
                          setDeleteId(p.id);
                        }}
                      >
                        <Delete fontSize="small" />
                      </IconButton>
                    )}
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </TableContainer>
      )}

      <Dialog open={createOpen} onClose={() => setCreateOpen(false)} maxWidth="sm" fullWidth>
        <DialogTitle>{t("playlists:create_title")}</DialogTitle>
        <DialogContent sx={{ display: "flex", flexDirection: "column", gap: 2, pt: "16px !important" }}>
          <TextField
            label={t("playlists:name_label")}
            value={newName}
            onChange={(e) => setNewName(e.target.value)}
            fullWidth
            autoFocus
          />
          <TextField
            label={t("playlists:description_label")}
            value={newDesc}
            onChange={(e) => setNewDesc(e.target.value)}
            fullWidth
            multiline
            rows={2}
          />
          <PlaylistModeField value={newMode} onChange={setNewMode} />
          {can("station.recordings") && <PlaylistRecordingFields value={newRecording} onChange={setNewRecording} />}
        </DialogContent>
        <DialogActions>
          <Button onClick={() => setCreateOpen(false)}>{t("common:cancel")}</Button>
          <Button variant="contained" onClick={handleCreate} disabled={!newName.trim() || createPlaylist.isPending}>
            {createPlaylist.isPending ? t("common:creating") : t("common:create")}
          </Button>
        </DialogActions>
      </Dialog>

      <Dialog open={!!deleteId} onClose={() => setDeleteId(null)}>
        <DialogTitle>{t("playlists:delete_title")}</DialogTitle>
        <DialogContent>
          <Typography>{t("playlists:delete_message", { name: playlistToDelete?.name })}</Typography>
          {usage.data && <PlaylistUsageWarning usage={usage.data} />}
          {usage.isError && (
            <Alert severity="warning" sx={{ mt: 2 }}>
              {t("playlists:usage_unknown")}
            </Alert>
          )}
        </DialogContent>
        <DialogActions>
          <Button onClick={() => setDeleteId(null)}>{t("common:cancel")}</Button>
          <Button
            color="error"
            variant="contained"
            onClick={handleDelete}
            disabled={deletePlaylist.isPending || usage.isFetching}
          >
            {deletePlaylist.isPending ? t("common:deleting") : t("common:delete")}
          </Button>
        </DialogActions>
      </Dialog>
    </Box>
  );
}
