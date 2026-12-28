import Add from "@mui/icons-material/Add";
import Close from "@mui/icons-material/Close";
import Delete from "@mui/icons-material/Delete";
import Edit from "@mui/icons-material/Edit";
import FilterAlt from "@mui/icons-material/FilterAlt";
import InfoOutlined from "@mui/icons-material/InfoOutlined";
import Person from "@mui/icons-material/Person";
import Search from "@mui/icons-material/Search";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import Checkbox from "@mui/material/Checkbox";
import Chip from "@mui/material/Chip";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogContentText from "@mui/material/DialogContentText";
import DialogTitle from "@mui/material/DialogTitle";
import IconButton from "@mui/material/IconButton";
import InputAdornment from "@mui/material/InputAdornment";
import MenuItem from "@mui/material/MenuItem";
import Paper from "@mui/material/Paper";
import Skeleton from "@mui/material/Skeleton";
import Stack from "@mui/material/Stack";
import Tab from "@mui/material/Tab";
import Table from "@mui/material/Table";
import TableBody from "@mui/material/TableBody";
import TableCell from "@mui/material/TableCell";
import TableContainer from "@mui/material/TableContainer";
import TableHead from "@mui/material/TableHead";
import TableRow from "@mui/material/TableRow";
import TableSortLabel from "@mui/material/TableSortLabel";
import Tabs from "@mui/material/Tabs";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useQueryClient } from "@tanstack/react-query";
import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useSearchParams } from "react-router-dom";
import { ArtistChips } from "@/components/artists/artist-chips";
import { DuplicatesView } from "@/components/duplicates/duplicates-view";
import { type EditSongData, EditSongDialog } from "@/components/edit-song-dialog";
import { ErrorDetails } from "@/components/error-details";
import { MobileList } from "@/components/mobile-list";
import { MobileSort } from "@/components/mobile-sort";
import { PageHeader } from "@/components/page-header";
import { fmt } from "@/components/queue";
import { RowActionsMenu } from "@/components/row-actions-menu";
import { SongCover } from "@/components/song-cover";
import { SongDetailsDialog } from "@/components/song-details-dialog";
import { UploadSongDialog } from "@/components/upload-song-dialog";
import { ValidityChip } from "@/components/validity-chip";
import { useFolders } from "@/hooks/use-files";
import { useIsMobile } from "@/hooks/use-is-mobile";
import { usePermissions } from "@/hooks/use-permissions";
import {
  useDeleteSong,
  useDeleteSongsBatch,
  usePurgeMissingSongs,
  useScanLibrary,
  useSongs,
  useUpdateSong,
} from "@/hooks/use-songs";
import { useStations } from "@/hooks/use-stations";
import { artistKey } from "@/lib/artists";
import { isHttpError, serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Song } from "@/types";

type SongSortKey = "title" | "artist" | "album" | "duration";

function matchesFolder(song: Song, folder: string) {
  const dir = song.file_path.includes("/") ? song.file_path.slice(0, song.file_path.lastIndexOf("/")) : "";
  return dir === folder;
}

const VIEWS = ["songs", "duplicates"] as const;

export function SongsPage() {
  const { t } = useTranslation();
  const { isDemo } = usePermissions();
  const [params, setParams] = useSearchParams();
  // Demo accounts have no access to the duplicates.
  const view = !isDemo && params.get("view") === "duplicates" ? "duplicates" : "songs";

  const tabs = isDemo ? null : (
    <Tabs
      value={view}
      onChange={(_, value: (typeof VIEWS)[number]) =>
        setParams(value === "songs" ? {} : { view: value }, { replace: true })
      }
      sx={{ borderBottom: 1, borderColor: "divider", minWidth: 0 }}
    >
      {VIEWS.map((name) => (
        <Tab key={name} value={name} label={t(`duplicates:tab_${name}`)} />
      ))}
    </Tabs>
  );
  if (view === "songs") return <SongList tabs={tabs} />;
  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3 }}>
      <PageHeader title={t("songs:title")} subtitle={t("songs:subtitle")} />
      {tabs}
      <DuplicatesView />
    </Box>
  );
}

function SongList({ tabs }: { tabs: ReactNode }) {
  const { t } = useTranslation();
  const { showSnackbar, showError } = useSnackbar();
  const { can } = usePermissions();
  const canEdit = can("library.edit");
  const canDelete = can("library.delete");
  const { data: stations } = useStations();
  const isMobile = useIsMobile();
  const queryClient = useQueryClient();
  const deleteSong = useDeleteSong();
  const deleteSongsBatch = useDeleteSongsBatch();
  const purgeMissing = usePurgeMissingSongs();
  const { data: folders } = useFolders();

  const [search, setSearch] = useState("");
  const [params, setParams] = useSearchParams();
  const artistFilter = params.get("artist") ?? "";
  const clearArtistFilter = () => setParams({}, { replace: true });
  // Whoever follows an artist wants all their songs, not those that were searched for.
  useEffect(() => {
    if (artistFilter) setSearch("");
  }, [artistFilter]);
  const [uploadOpen, setUploadOpen] = useState(false);
  const [deleteId, setDeleteId] = useState<string | null>(null);
  const [selectedIds, setSelectedIds] = useState<Set<string>>(new Set());
  // As the dialog named them, whatever is loaded while it is open.
  const [batchDeleteIds, setBatchDeleteIds] = useState<string[] | null>(null);
  const [detailsSongId, setDetailsSongId] = useState<string | null>(null);
  const [purgeOpen, setPurgeOpen] = useState(false);
  const [folderFilter, setFolderFilter] = useState("");
  const [missingOnly, setMissingOnly] = useState(false);
  const [sortKey, setSortKey] = useState<SongSortKey>("title");
  const [sortOrder, setSortOrder] = useState<"asc" | "desc">("asc");
  const [editSong, setEditSong] = useState<EditSongData | null>(null);
  const updateSong = useUpdateSong();

  const [uploadResult, setUploadResult] = useState<{
    created: number;
    failed: number;
    skipped: number;
  } | null>(null);

  const { data: songs, isLoading, isError, error } = useSongs();

  const filtered = useMemo(() => {
    const term = search.toLowerCase();
    const wantedArtist = artistKey(artistFilter);
    const result = (songs ?? []).filter((song) => {
      if (
        term &&
        !song.title.toLowerCase().includes(term) &&
        !song.artist.toLowerCase().includes(term) &&
        !song.album.toLowerCase().includes(term) &&
        !song.artists.some((name) => name.toLowerCase().includes(term))
      ) {
        return false;
      }
      if (wantedArtist && !song.artists.some((name) => artistKey(name) === wantedArtist)) return false;
      if (missingOnly && !song.missing_since) return false;
      if (folderFilter && !matchesFolder(song, folderFilter)) return false;
      return true;
    });
    const direction = sortOrder === "asc" ? 1 : -1;
    return result.sort((a, b) => {
      let cmp: number;
      if (sortKey === "duration") cmp = a.duration - b.duration;
      else cmp = a[sortKey].localeCompare(b[sortKey]);
      return cmp * direction;
    });
  }, [songs, search, artistFilter, missingOnly, folderFilter, sortKey, sortOrder]);
  // What a search or a filter hides must not be deleted.
  const selected = useMemo(() => filtered.filter((song) => selectedIds.has(song.id)), [filtered, selectedIds]);
  const allSelected = filtered.length > 0 && selected.length === filtered.length;

  const missingCount = useMemo(() => (songs ?? []).filter((song) => song.missing_since).length, [songs]);

  // Lazy library scan: files dropped into the music folder (FTP/manual
  // copies) appear on the next library open. Runs once per mount; the
  // backend additionally throttles repeat scans.
  const { mutate: scanOnMount } = useScanLibrary();
  const scannedRef = useRef(false);
  useEffect(() => {
    if (!canEdit || scannedRef.current) return;
    scannedRef.current = true;
    scanOnMount(undefined, {
      onSuccess: (report) => {
        if (!report.throttled && report.added > 0) {
          showSnackbar(t("songs:scanned_added", { count: report.added }), "success");
        }
      },
      onError: (err) => {
        reportHttpError(showError, err, "Failed to scan music library");
      },
    });
  }, [canEdit, scanOnMount, showSnackbar, showError, t]);

  const handleDelete = async () => {
    if (deleteId) {
      try {
        await deleteSong.mutateAsync(deleteId);
        setDeleteId(null);
      } catch (err) {
        reportHttpError(showError, err, "Failed to delete song");
      }
    }
  };

  const handleSelectAll = () => {
    setSelectedIds(allSelected ? new Set() : new Set(filtered.map((s) => s.id)));
  };

  const handleSelectOne = (id: string) => {
    const next = new Set(selectedIds);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    setSelectedIds(next);
  };

  const handleBatchDelete = async () => {
    if (!batchDeleteIds) return;
    try {
      await deleteSongsBatch.mutateAsync(batchDeleteIds);
      setSelectedIds(new Set());
      showSnackbar(t("songs:deleted_selected", { count: batchDeleteIds.length }), "success");
    } catch (err) {
      reportHttpError(showError, err, "Failed to delete songs");
    }
    setBatchDeleteIds(null);
  };

  const handlePurgeMissing = async () => {
    try {
      await purgeMissing.mutateAsync();
      setPurgeOpen(false);
      showSnackbar(t("songs:delete_missing_done", { count: missingCount }), "success");
    } catch (err) {
      reportHttpError(showError, err, "Failed to delete missing songs");
    }
  };

  const handleSort = (key: SongSortKey) => {
    if (sortKey === key) setSortOrder((prev) => (prev === "asc" ? "desc" : "asc"));
    else {
      setSortKey(key);
      setSortOrder("asc");
    }
  };

  if (isError) {
    return (
      <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <Alert severity="error">
          {(() => {
            const info = isHttpError(error);
            const server = serverMessage(error);
            return (
              <ErrorDetails
                title={server ?? "Failed to load songs"}
                details={{ ...info, message: server ?? "Failed to load songs" }}
              />
            );
          })()}
        </Alert>
      </Box>
    );
  }

  const emptyText = missingOnly
    ? t("songs:empty_missing")
    : search || artistFilter
      ? t("songs:empty_search")
      : t("songs:empty_library");

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3 }}>
      <PageHeader
        title={t("songs:title")}
        subtitle={t("songs:subtitle")}
        actions={
          <>
            <Chip
              icon={<FilterAlt />}
              label={t("songs:filter_missing")}
              onClick={() => setMissingOnly((value) => !value)}
              color={missingOnly ? "primary" : "default"}
              variant={missingOnly ? "filled" : "outlined"}
            />
            {canDelete && isMobile && filtered && filtered.length > 0 && (
              <Button size="small" variant="text" onClick={handleSelectAll}>
                {allSelected ? t("common:clear") : t("common:select_all")}
              </Button>
            )}
            {selected.length > 0 && (
              <>
                <Button
                  variant="outlined"
                  color="error"
                  startIcon={<Delete />}
                  onClick={() => setBatchDeleteIds(selected.map((song) => song.id))}
                  disabled={deleteSongsBatch.isPending}
                >
                  {t("songs:delete_selected", { count: selected.length })}
                </Button>
                <Button variant="text" size="small" startIcon={<Close />} onClick={() => setSelectedIds(new Set())}>
                  {t("common:clear")}
                </Button>
              </>
            )}
            {canDelete && missingCount > 0 && (
              <Button variant="outlined" color="error" startIcon={<Delete />} onClick={() => setPurgeOpen(true)}>
                {t("songs:delete_all_missing")}
              </Button>
            )}
            {canEdit && (
              <Button variant="contained" startIcon={<Add />} onClick={() => setUploadOpen(true)}>
                {t("songs:upload")}
              </Button>
            )}
          </>
        }
      />

      {tabs}

      {uploadResult && (
        <Alert severity="success" onClose={() => setUploadResult(null)}>
          {uploadResult.failed > 0
            ? t("songs:uploaded_result_failed", { created: uploadResult.created, failed: uploadResult.failed })
            : uploadResult.skipped > 0
              ? t("songs:uploaded_result_skipped", { created: uploadResult.created, skipped: uploadResult.skipped })
              : t("songs:uploaded_result", { created: uploadResult.created })}
        </Alert>
      )}

      <Stack
        direction={{ xs: "column", sm: "row" }}
        spacing={1.5}
        useFlexGap
        sx={{ flexWrap: "wrap", alignItems: { xs: "stretch", sm: "center" } }}
      >
        <TextField
          size="small"
          placeholder={t("songs:search_placeholder")}
          value={search}
          onChange={(e) => setSearch(e.target.value)}
          slotProps={{
            input: {
              startAdornment: (
                <InputAdornment position="start">
                  <Search fontSize="small" />
                </InputAdornment>
              ),
            },
          }}
          sx={{
            maxWidth: { xs: "100%", sm: 400 },
            minWidth: { xs: 0, sm: 240 },
            flex: { xs: "1 1 100%", sm: "0 1 auto" },
          }}
        />
        <TextField
          select
          size="small"
          label={t("songs:filter_folder")}
          value={folderFilter}
          onChange={(e) => setFolderFilter(e.target.value)}
          sx={{ minWidth: { xs: 0, sm: 180 }, flex: { xs: "1 1 100%", sm: "0 1 auto" } }}
        >
          <MenuItem value="">{t("songs:filter_all_folders")}</MenuItem>
          {(folders ?? []).map((folder) => (
            <MenuItem key={folder} value={folder}>
              {folder}
            </MenuItem>
          ))}
        </TextField>
        {artistFilter && (
          <Chip
            icon={<Person />}
            color="primary"
            label={t("artists:filter", { name: artistFilter })}
            aria-label={t("artists:filter_clear", { name: artistFilter })}
            onClick={clearArtistFilter}
            onDelete={clearArtistFilter}
            sx={{ alignSelf: { xs: "flex-start", sm: "auto" }, maxWidth: "100%" }}
          />
        )}
      </Stack>
      {isMobile && (
        <MobileSort
          value={sortKey}
          order={sortOrder}
          onSort={handleSort}
          options={[
            { value: "title", label: t("songs:table_title") },
            { value: "artist", label: t("songs:table_artist") },
            { value: "album", label: t("songs:table_album") },
            { value: "duration", label: t("songs:table_duration") },
          ]}
        />
      )}

      {isLoading ? (
        <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
          <Skeleton variant="rounded" height={300} />
        </Box>
      ) : isMobile ? (
        <MobileList>
          {filtered && filtered.length > 0 ? (
            filtered.map((song) => (
              <Card key={song.id} variant="outlined" sx={{ borderRadius: 3 }}>
                <CardContent
                  sx={{ p: 1.5, "&:last-child": { pb: 1.5 }, display: "flex", alignItems: "center", gap: 1 }}
                >
                  {canDelete && (
                    <Checkbox
                      size="small"
                      checked={selectedIds.has(song.id)}
                      onChange={() => handleSelectOne(song.id)}
                      slotProps={{ input: { "aria-label": song.title } }}
                    />
                  )}
                  <SongCover songId={song.id} hasCover={song.has_cover} />
                  <Box sx={{ flex: 1, minWidth: 0 }}>
                    <Box sx={{ display: "flex", alignItems: "center", gap: 0.5, minWidth: 0 }}>
                      <Typography variant="body2" noWrap sx={{ fontWeight: 600 }}>
                        {song.title}
                      </Typography>
                      {song.missing_since && (
                        <Chip
                          label={t("songs:missing_file")}
                          color="error"
                          size="small"
                          variant="outlined"
                          sx={{ height: 20, flexShrink: 0 }}
                        />
                      )}
                      <ValidityChip dates={song} />
                    </Box>
                    {song.artists.length > 0 && (
                      <Box sx={{ my: 0.25 }}>
                        <ArtistChips artists={song.artists} max={2} />
                      </Box>
                    )}
                    <Typography variant="caption" color="text.secondary" component="div" noWrap>
                      {[song.artists.length === 0 && (song.artist || "\u2014"), song.album].filter(Boolean).join(" · ")}
                    </Typography>
                    <Typography variant="caption" color="text.secondary">
                      {song.duration > 0 ? fmt(song.duration) : t("common:duration_unknown")}
                    </Typography>
                  </Box>
                  <RowActionsMenu
                    actions={[
                      {
                        label: t("songs:details"),
                        icon: <InfoOutlined fontSize="small" />,
                        onClick: () => setDetailsSongId(song.id),
                      },
                      ...(canEdit
                        ? [
                            {
                              label: t("common:edit"),
                              icon: <Edit fontSize="small" />,
                              onClick: () => setEditSong(song),
                            },
                          ]
                        : []),
                      ...(canDelete
                        ? [
                            {
                              label: t("common:delete"),
                              icon: <Delete fontSize="small" />,
                              onClick: () => setDeleteId(song.id),
                              destructive: true,
                            },
                          ]
                        : []),
                    ]}
                  />
                </CardContent>
              </Card>
            ))
          ) : (
            <Paper
              variant="outlined"
              sx={{ py: 6, px: 2, textAlign: "center", color: "text.secondary", borderRadius: 3 }}
            >
              {emptyText}
            </Paper>
          )}
        </MobileList>
      ) : (
        <TableContainer
          component={Paper}
          variant="outlined"
          sx={{
            borderRadius: 3,
            "& .MuiTableCell-root:first-of-type": { pl: 3 },
            "& .MuiTableCell-root:last-of-type": { pr: 3 },
          }}
        >
          <Table>
            <TableHead>
              <TableRow>
                {canDelete && (
                  <TableCell sx={{ fontWeight: 600, width: 50 }}>
                    <Checkbox
                      size="small"
                      indeterminate={selected.length > 0 && !allSelected}
                      checked={allSelected}
                      onChange={handleSelectAll}
                      slotProps={{ input: { "aria-label": t("common:select_all") } }}
                    />
                  </TableCell>
                )}
                <TableCell sx={{ fontWeight: 600, width: 50 }} />
                <TableCell sortDirection={sortKey === "title" ? sortOrder : false}>
                  <TableSortLabel
                    active={sortKey === "title"}
                    direction={sortOrder}
                    onClick={() => handleSort("title")}
                  >
                    {t("songs:table_title")}
                  </TableSortLabel>
                </TableCell>
                <TableCell sortDirection={sortKey === "artist" ? sortOrder : false}>
                  <TableSortLabel
                    active={sortKey === "artist"}
                    direction={sortOrder}
                    onClick={() => handleSort("artist")}
                  >
                    {t("songs:table_artist")}
                  </TableSortLabel>
                </TableCell>
                <TableCell sortDirection={sortKey === "album" ? sortOrder : false}>
                  <TableSortLabel
                    active={sortKey === "album"}
                    direction={sortOrder}
                    onClick={() => handleSort("album")}
                  >
                    {t("songs:table_album")}
                  </TableSortLabel>
                </TableCell>
                <TableCell sortDirection={sortKey === "duration" ? sortOrder : false}>
                  <TableSortLabel
                    active={sortKey === "duration"}
                    direction={sortOrder}
                    onClick={() => handleSort("duration")}
                  >
                    {t("songs:table_duration")}
                  </TableSortLabel>
                </TableCell>
                <TableCell sx={{ fontWeight: 600 }}>{t("songs:table_stations")}</TableCell>
                <TableCell sx={{ fontWeight: 600, width: 120 }} />
              </TableRow>
            </TableHead>
            <TableBody>
              {filtered && filtered.length > 0 ? (
                filtered.map((song) => (
                  <TableRow key={song.id} hover>
                    {canDelete && (
                      <TableCell>
                        <Checkbox
                          size="small"
                          checked={selectedIds.has(song.id)}
                          onChange={() => handleSelectOne(song.id)}
                          slotProps={{ input: { "aria-label": song.title } }}
                        />
                      </TableCell>
                    )}
                    <TableCell>
                      <SongCover songId={song.id} hasCover={song.has_cover} />
                    </TableCell>
                    <TableCell
                      sx={{
                        fontWeight: 500,
                        maxWidth: 200,
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                        whiteSpace: "nowrap",
                      }}
                    >
                      <Box sx={{ display: "flex", alignItems: "center", gap: 1 }}>
                        <Box
                          component="span"
                          sx={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}
                        >
                          {song.title}
                        </Box>
                        {song.missing_since && (
                          <Chip label={t("songs:missing_file")} color="error" size="small" variant="outlined" />
                        )}
                        <ValidityChip dates={song} />
                      </Box>
                    </TableCell>
                    <TableCell sx={{ minWidth: 140 }} title={song.artist || undefined}>
                      {song.artists.length > 0 ? (
                        <ArtistChips artists={song.artists} max={3} />
                      ) : (
                        song.artist || "\u2014"
                      )}
                    </TableCell>
                    <TableCell color="text.secondary">{song.album || "\u2014"}</TableCell>
                    <TableCell>
                      <Typography variant="body2" color="text.secondary">
                        {song.duration > 0 ? fmt(song.duration) : t("common:duration_unknown")}
                      </Typography>
                    </TableCell>
                    <TableCell>
                      <Typography variant="body2" color="text.secondary">
                        {song.station_ids.length}
                      </Typography>
                    </TableCell>
                    <TableCell>
                      <Box sx={{ display: "flex", gap: 0.5 }}>
                        <IconButton
                          size="small"
                          aria-label={t("songs:details")}
                          onClick={() => setDetailsSongId(song.id)}
                        >
                          <InfoOutlined fontSize="small" />
                        </IconButton>
                        {canEdit && (
                          <IconButton size="small" aria-label={t("common:edit")} onClick={() => setEditSong(song)}>
                            <Edit fontSize="small" />
                          </IconButton>
                        )}
                        {canDelete && (
                          <IconButton
                            size="small"
                            aria-label={t("common:delete")}
                            onClick={() => setDeleteId(song.id)}
                            color="error"
                          >
                            <Delete fontSize="small" />
                          </IconButton>
                        )}
                      </Box>
                    </TableCell>
                  </TableRow>
                ))
              ) : (
                <TableRow>
                  <TableCell colSpan={canDelete ? 8 : 7} align="center" sx={{ py: 6, color: "text.secondary" }}>
                    {emptyText}
                  </TableCell>
                </TableRow>
              )}
            </TableBody>
          </Table>
        </TableContainer>
      )}

      <UploadSongDialog
        open={uploadOpen}
        stations={stations?.filter((station) => can("station.programming", station.id))}
        onFinished={({ created, failed, skipped }) => {
          queryClient.invalidateQueries({ queryKey: ["songs"] });
          if (created > 0) {
            setUploadResult({ created, failed, skipped });
            setTimeout(() => setUploadResult(null), 4000);
          } else {
            showSnackbar(t("songs:upload_failed"), "error");
          }
        }}
        onClose={() => setUploadOpen(false)}
      />

      <Dialog open={!!deleteId} onClose={() => setDeleteId(null)} slotProps={{ paper: { sx: { borderRadius: 3 } } }}>
        <DialogTitle sx={{ px: 3, pt: 3, pb: 0 }}>{t("songs:delete_title")}</DialogTitle>
        <DialogContent sx={{ px: 3, pt: 3, pb: 2 }}>
          <DialogContentText>{t("songs:delete_message")}</DialogContentText>
        </DialogContent>
        <DialogActions sx={{ px: 3, pb: 3 }}>
          <Button onClick={() => setDeleteId(null)}>{t("common:cancel")}</Button>
          <Button onClick={handleDelete} variant="contained" color="error" disabled={deleteSong.isPending}>
            {deleteSong.isPending ? t("common:deleting") : t("common:delete")}
          </Button>
        </DialogActions>
      </Dialog>

      {batchDeleteIds && (
        <ConfirmDialog
          title={t("songs:delete_selected_title")}
          message={t("songs:delete_selected_message", { count: batchDeleteIds.length })}
          confirmLabel={deleteSongsBatch.isPending ? t("common:deleting") : t("common:delete")}
          pending={deleteSongsBatch.isPending}
          onConfirm={handleBatchDelete}
          onClose={() => {
            if (!deleteSongsBatch.isPending) setBatchDeleteIds(null);
          }}
        />
      )}

      <EditSongDialog
        song={editSong}
        hasCover={songs?.find((song) => song.id === editSong?.id)?.has_cover ?? false}
        isPending={updateSong.isPending}
        onSave={(id, data, writeToFile) =>
          updateSong.mutate(
            { id, data, writeToFile },
            {
              onSuccess: () => {
                if (writeToFile) showSnackbar(t("songs:written_to_file"), "success");
              },
              onError: (err) => {
                reportHttpError(showError, err, "Failed to update song");
              },
            },
          )
        }
        onClose={() => setEditSong(null)}
      />

      <Dialog open={purgeOpen} onClose={() => setPurgeOpen(false)} slotProps={{ paper: { sx: { borderRadius: 3 } } }}>
        <DialogTitle sx={{ px: 3, pt: 3, pb: 0 }}>{t("songs:delete_missing_title")}</DialogTitle>
        <DialogContent sx={{ px: 3, pt: 3, pb: 2 }}>
          <DialogContentText>{t("songs:delete_missing_message", { count: missingCount })}</DialogContentText>
        </DialogContent>
        <DialogActions sx={{ px: 3, pb: 3 }}>
          <Button onClick={() => setPurgeOpen(false)}>{t("common:cancel")}</Button>
          <Button onClick={handlePurgeMissing} variant="contained" color="error" disabled={purgeMissing.isPending}>
            {purgeMissing.isPending ? t("common:deleting") : t("common:delete")}
          </Button>
        </DialogActions>
      </Dialog>

      <SongDetailsDialog songId={detailsSongId} onClose={() => setDetailsSongId(null)} />
    </Box>
  );
}
