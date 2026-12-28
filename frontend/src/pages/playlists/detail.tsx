import {
  closestCenter,
  DndContext,
  type DragEndEvent,
  KeyboardSensor,
  PointerSensor,
  useSensor,
  useSensors,
} from "@dnd-kit/core";
import { arrayMove, SortableContext, useSortable, verticalListSortingStrategy } from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import Add from "@mui/icons-material/Add";
import ArrowBack from "@mui/icons-material/ArrowBack";
import Close from "@mui/icons-material/Close";
import Delete from "@mui/icons-material/Delete";
import MusicNote from "@mui/icons-material/MusicNote";
import QueueMusic from "@mui/icons-material/QueueMusic";
import Search from "@mui/icons-material/Search";
import SortByAlpha from "@mui/icons-material/SortByAlpha";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import Checkbox from "@mui/material/Checkbox";
import IconButton from "@mui/material/IconButton";
import InputAdornment from "@mui/material/InputAdornment";
import Paper from "@mui/material/Paper";
import Skeleton from "@mui/material/Skeleton";
import Table from "@mui/material/Table";
import TableBody from "@mui/material/TableBody";
import TableCell from "@mui/material/TableCell";
import TableContainer from "@mui/material/TableContainer";
import TableHead from "@mui/material/TableHead";
import TablePagination from "@mui/material/TablePagination";
import TableRow from "@mui/material/TableRow";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "react-router-dom";
import { ErrorDetails } from "@/components/error-details";
import { MobileList } from "@/components/mobile-list";
import { fmt, GripDots } from "@/components/queue";
import { SongCover } from "@/components/song-cover";
import { ValidityChip } from "@/components/validity-chip";
import { useIsMobile } from "@/hooks/use-is-mobile";
import { usePermissions } from "@/hooks/use-permissions";
import {
  useAddPlaylistToQueue,
  usePlaylist,
  usePlaylistSongs,
  useRemovePlaylistSong,
  useRemovePlaylistSongsBatch,
  useReorderPlaylistSongs,
  useSortPlaylistSongs,
  useUpdatePlaylist,
} from "@/hooks/use-playlists";
import { useStations } from "@/hooks/use-stations";
import { isHttpError, serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { PlaylistSong } from "@/types";
import { AddSongsToPlaylistDialog } from "./add-songs-dialog";
import { AddPlaylistToQueueDialog } from "./add-to-queue-dialog";
import { PlaylistEditDialog } from "./playlist-edit-dialog";
import { ChartChip } from "./playlist-mode";
import { SortSongsDialog } from "./sort-songs-dialog";

function SortablePlaylistSongRow({
  song,
  canEdit,
  selected,
  onToggleSelect,
  onRemove,
  removeDisabled,
}: {
  song: PlaylistSong;
  canEdit: boolean;
  selected: boolean;
  onToggleSelect: () => void;
  onRemove: () => void;
  removeDisabled: boolean;
}) {
  const { t } = useTranslation();
  const isMobile = useIsMobile();
  const { attributes, listeners, setNodeRef, transform, transition, isDragging } = useSortable({
    id: song.id,
    disabled: !canEdit,
  });

  const style = {
    transform: CSS.Transform.toString(transform),
    transition,
    opacity: isDragging ? 0.5 : 1,
    zIndex: isDragging ? 10 : undefined,
    position: "relative" as const,
  };

  if (isMobile) {
    return (
      <Card ref={setNodeRef} style={style} variant="outlined" sx={{ borderRadius: 3 }}>
        <CardContent sx={{ p: 1, "&:last-child": { pb: 1 }, display: "flex", alignItems: "center", gap: 0.5 }}>
          {canEdit && (
            <>
              <IconButton {...attributes} {...listeners} sx={{ touchAction: "none", cursor: "grab" }}>
                <GripDots />
              </IconButton>
              <Checkbox
                checked={selected}
                onChange={onToggleSelect}
                slotProps={{ input: { "aria-label": song.title } }}
              />
            </>
          )}
          <SongCover songId={song.song_id} hasCover={song.has_cover} />
          <Box sx={{ flex: 1, minWidth: 0 }}>
            <Box sx={{ display: "flex", alignItems: "center", gap: 0.5, minWidth: 0 }}>
              <Typography variant="body2" noWrap sx={{ fontWeight: 600 }}>
                {song.title}
              </Typography>
              <ValidityChip dates={song} />
            </Box>
            <Typography variant="caption" color="text.secondary" component="div" noWrap>
              {song.artist || "—"}
              {song.album ? ` · ${song.album}` : ""}
            </Typography>
            <Typography variant="caption" color="text.secondary" component="div" noWrap>
              {song.duration > 0 ? fmt(song.duration) : t("common:duration_unknown")}
              {" · "}
              {song.file_name}
            </Typography>
          </Box>
          {canEdit && (
            <IconButton aria-label={t("common:delete")} color="error" disabled={removeDisabled} onClick={onRemove}>
              <Delete fontSize="small" />
            </IconButton>
          )}
        </CardContent>
      </Card>
    );
  }

  return (
    <TableRow ref={setNodeRef} style={style} hover>
      {canEdit && (
        <TableCell>
          <Checkbox size="small" checked={selected} onChange={onToggleSelect} />
        </TableCell>
      )}
      <TableCell sx={{ color: "text.secondary" }}>{song.position + 1}</TableCell>
      {canEdit && (
        <TableCell>
          <Box
            {...attributes}
            {...listeners}
            sx={{
              cursor: "grab",
              touchAction: "none",
              display: "flex",
              color: "text.secondary",
              "&:hover": { color: "text.primary" },
            }}
          >
            <GripDots />
          </Box>
        </TableCell>
      )}
      <TableCell>
        <SongCover songId={song.song_id} hasCover={song.has_cover} />
      </TableCell>
      <TableCell sx={{ maxWidth: 200 }}>
        <Box sx={{ display: "flex", alignItems: "center", gap: 1 }}>
          <Typography variant="body2" noWrap sx={{ fontWeight: 500 }}>
            {song.title}
          </Typography>
          <ValidityChip dates={song} />
        </Box>
        <Typography variant="caption" color="text.secondary" component="div" noWrap title={song.file_name}>
          {song.file_name}
        </Typography>
      </TableCell>
      <TableCell color="text.secondary">{song.artist || "\u2014"}</TableCell>
      <TableCell color="text.secondary">{song.album || "\u2014"}</TableCell>
      <TableCell>
        <Typography variant="body2" color="text.secondary">
          {song.duration > 0 ? fmt(song.duration) : t("common:duration_unknown")}
        </Typography>
      </TableCell>
      {canEdit && (
        <TableCell sx={{ pr: 4 }}>
          <IconButton size="small" color="error" disabled={removeDisabled} onClick={onRemove}>
            <Delete fontSize="small" />
          </IconButton>
        </TableCell>
      )}
    </TableRow>
  );
}

export function PlaylistDetailPage() {
  const { t } = useTranslation();
  const { showSnackbar, showError } = useSnackbar();
  const { id: unsafeId } = useParams<{ id: string }>();
  const id = unsafeId!;
  const navigate = useNavigate();
  const isMobile = useIsMobile();

  const [search, setSearch] = useState("");
  const [selectedIds, setSelectedIds] = useState<Set<string>>(new Set());
  const [page, setPage] = useState(0);
  const [perPage, setPerPage] = useState(50);
  const [editOpen, setEditOpen] = useState(false);
  const [addOpen, setAddOpen] = useState(false);
  const [queueDialogOpen, setQueueDialogOpen] = useState(false);
  const [sortOpen, setSortOpen] = useState(false);

  const {
    data: playlist,
    isLoading: loadingPlaylist,
    isError: playlistError,
    error: playlistLoadError,
  } = usePlaylist(id);

  useEffect(() => {
    // The id stays, because another playlist may have the same slug.
    if (playlist?.slug && id !== playlist.slug && id !== playlist.id) {
      navigate(`/playlists/${playlist.slug}`, { replace: true });
    }
  }, [playlist?.slug, playlist?.id, id, navigate]);
  const {
    data: songsData,
    isLoading: loadingSongs,
    isError: songsError,
    error: songsLoadError,
  } = usePlaylistSongs(id, page + 1, perPage);
  const songs = songsData?.songs;
  const songTotal = songsData?.total ?? 0;
  const { can } = usePermissions();
  const canChangeSongs = !!playlist && can("playlist.songs", playlist.id);
  // They are chosen from the library.
  const canAddSongs = canChangeSongs && can("library.view");
  const { data: stations } = useStations();
  const removeSong = useRemovePlaylistSong(id);
  const updatePlaylist = useUpdatePlaylist(id);
  const addToQueue = useAddPlaylistToQueue();
  const removeSongsBatch = useRemovePlaylistSongsBatch(id);
  const reorderSongs = useReorderPlaylistSongs(id);
  const sortSongs = useSortPlaylistSongs(id);

  const filteredSongs = useMemo(() => {
    if (!songs) return [];
    if (!search.trim()) return songs;
    const q = search.toLowerCase();
    return songs.filter(
      (s) =>
        s.title.toLowerCase().includes(q) || s.artist.toLowerCase().includes(q) || s.album.toLowerCase().includes(q),
    );
  }, [songs, search]);

  const handleSelectAll = () => {
    if (selectedIds.size === filteredSongs.length) {
      setSelectedIds(new Set());
    } else {
      setSelectedIds(new Set(filteredSongs.map((s) => s.song_id)));
    }
  };

  const handleSelectOne = (songId: string) => {
    const next = new Set(selectedIds);
    if (next.has(songId)) next.delete(songId);
    else next.add(songId);
    setSelectedIds(next);
  };

  const handleBatchRemove = async () => {
    try {
      await removeSongsBatch.mutateAsync(Array.from(selectedIds));
      setSelectedIds(new Set());
      showSnackbar(`Removed ${selectedIds.size} song(s) from playlist`, "success");
    } catch (err) {
      reportHttpError(showError, err, "Failed to remove songs");
    }
  };

  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 5 } }),
    useSensor(KeyboardSensor),
  );

  const handleDragEnd = (event: DragEndEvent) => {
    if (!songs) return;
    const { active, over } = event;
    if (!over || active.id === over.id) return;
    const oldIdx = songs.findIndex((s) => s.id === active.id);
    const newIdx = songs.findIndex((s) => s.id === over.id);
    if (oldIdx === -1 || newIdx === -1) return;
    const reordered = arrayMove(songs, oldIdx, newIdx);
    reorderSongs.mutate(reordered.map((s) => s.song_id));
  };

  if (!id) return <Typography>Playlist not found.</Typography>;

  const handleAddToQueue = async (stationId: string) => {
    try {
      await addToQueue.mutateAsync({ playlist_id: id, station_id: stationId });
      setQueueDialogOpen(false);
    } catch (err) {
      reportHttpError(showError, err, "Failed to add playlist to queue");
    }
  };

  const isLoading = loadingPlaylist || loadingSongs;

  if (isLoading) {
    return (
      <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <Skeleton variant="text" width={200} height={40} />
        <Skeleton variant="rounded" height={300} />
      </Box>
    );
  }

  if (playlistError) {
    return (
      <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <Alert severity="error">
          {(() => {
            const info = isHttpError(playlistLoadError);
            const server = serverMessage(playlistLoadError);
            return (
              <ErrorDetails
                title={server ?? "Failed to load playlist"}
                details={{ ...info, message: server ?? "Failed to load playlist" }}
              />
            );
          })()}
        </Alert>
      </Box>
    );
  }

  if (songsError) {
    return (
      <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <Alert severity="error">
          {(() => {
            const info = isHttpError(songsLoadError);
            const server = serverMessage(songsLoadError);
            return (
              <ErrorDetails
                title={server ?? "Failed to load playlist songs"}
                details={{ ...info, message: server ?? "Failed to load playlist songs" }}
              />
            );
          })()}
        </Alert>
      </Box>
    );
  }

  if (!playlist) {
    return <Typography>{t("playlists:not_found")}</Typography>;
  }

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3 }}>
      <Box
        sx={{
          display: "flex",
          flexDirection: { xs: "column", md: "row" },
          alignItems: { xs: "stretch", md: "center" },
          gap: 2,
        }}
      >
        <Box sx={{ display: "flex", alignItems: "flex-start", gap: 1.5, flex: 1, minWidth: 0 }}>
          <IconButton onClick={() => navigate("/playlists")} aria-label={t("common:go_back")}>
            <ArrowBack />
          </IconButton>
          <Box sx={{ flex: 1, minWidth: 0 }}>
            <Box sx={{ display: "flex", alignItems: "center", gap: 1.5, flexWrap: "wrap" }}>
              <Typography variant="h4" sx={{ fontWeight: 700, wordBreak: "break-word" }}>
                {playlist.name}
              </Typography>
              {playlist.mode === "chart" && <ChartChip />}
              {can("playlist.edit", playlist.id) && (
                <Button size="small" variant="outlined" onClick={() => setEditOpen(true)}>
                  {t("common:edit")}
                </Button>
              )}
            </Box>
            {playlist.description && (
              <Typography variant="body2" color="text.secondary" sx={{ mt: 0.5 }}>
                {playlist.description}
              </Typography>
            )}
            <Typography variant="caption" color="text.secondary">
              {t("playlists:song_count", { count: playlist.song_count })}
            </Typography>
          </Box>
        </Box>
        <Box
          sx={{
            display: "flex",
            gap: 1,
            flexWrap: "wrap",
            justifyContent: { xs: "flex-start", md: "flex-end" },
          }}
        >
          {selectedIds.size > 0 && (
            <>
              <Button
                variant="outlined"
                color="error"
                startIcon={<Delete />}
                onClick={handleBatchRemove}
                disabled={removeSongsBatch.isPending}
              >
                {t("playlists:delete_selected", { count: selectedIds.size })}
              </Button>
              <Button variant="text" size="small" startIcon={<Close />} onClick={() => setSelectedIds(new Set())}>
                {t("common:clear")}
              </Button>
            </>
          )}
          {canChangeSongs && (
            <Button
              variant="outlined"
              startIcon={<SortByAlpha />}
              onClick={() => setSortOpen(true)}
              disabled={playlist.song_count === 0}
            >
              {t("playlists:sort_by_file_name")}
            </Button>
          )}
          {canAddSongs && (
            <Button variant="outlined" startIcon={<Add />} onClick={() => setAddOpen(true)}>
              {t("playlists:add_songs")}
            </Button>
          )}
          {can("station.queue") && (
            <Button
              variant="contained"
              startIcon={<QueueMusic />}
              onClick={() => setQueueDialogOpen(true)}
              disabled={playlist.song_count === 0}
            >
              {t("playlists:add_to_queue")}
            </Button>
          )}
        </Box>
      </Box>

      {!songs || songs.length === 0 ? (
        <Paper variant="outlined" sx={{ p: 6, textAlign: "center", borderRadius: 3 }}>
          <MusicNote sx={{ fontSize: 48, mb: 1, opacity: 0.3 }} />
          <Typography>{t("playlists:empty_detail")}</Typography>
          {canAddSongs && (
            <Typography variant="body2" color="text.secondary">
              {t("playlists:empty_detail_hint")}
            </Typography>
          )}
        </Paper>
      ) : (
        <>
          <TextField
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
            sx={{ maxWidth: { xs: "100%", sm: 400 } }}
          />
          {isMobile ? (
            <Box sx={{ display: "flex", flexDirection: "column", gap: 1.5 }}>
              {canChangeSongs && <Button onClick={handleSelectAll}>{t("common:select_all")}</Button>}
              <DndContext sensors={sensors} collisionDetection={closestCenter} onDragEnd={handleDragEnd}>
                <SortableContext items={filteredSongs.map((s) => s.id)} strategy={verticalListSortingStrategy}>
                  <MobileList>
                    {filteredSongs.length > 0 ? (
                      filteredSongs.map((s) => (
                        <SortablePlaylistSongRow
                          key={s.id}
                          song={s}
                          canEdit={canChangeSongs}
                          selected={selectedIds.has(s.song_id)}
                          onToggleSelect={() => handleSelectOne(s.song_id)}
                          removeDisabled={removeSong.isPending}
                          onRemove={() =>
                            removeSong.mutate(s.song_id, {
                              onError: (err) => {
                                reportHttpError(showError, err, "Failed to remove song from playlist");
                              },
                            })
                          }
                        />
                      ))
                    ) : (
                      <Paper
                        variant="outlined"
                        sx={{ py: 6, px: 2, textAlign: "center", color: "text.secondary", borderRadius: 3 }}
                      >
                        {t("songs:empty_search")}
                      </Paper>
                    )}
                  </MobileList>
                </SortableContext>
              </DndContext>
              <TablePagination
                component="div"
                count={songTotal}
                page={page}
                onPageChange={(_, newPage) => setPage(newPage)}
                rowsPerPage={perPage}
                onRowsPerPageChange={(e) => {
                  setPerPage(parseInt(e.target.value, 10));
                  setPage(0);
                }}
                rowsPerPageOptions={[25, 50, 100]}
              />
            </Box>
          ) : (
            <TableContainer component={Paper} variant="outlined" sx={{ borderRadius: 3 }}>
              <DndContext sensors={sensors} collisionDetection={closestCenter} onDragEnd={handleDragEnd}>
                <SortableContext items={songs?.map((s) => s.id) ?? []} strategy={verticalListSortingStrategy}>
                  <Table>
                    <TableHead>
                      <TableRow>
                        {canChangeSongs && (
                          <TableCell sx={{ fontWeight: 600, width: 50 }}>
                            <Checkbox
                              size="small"
                              indeterminate={selectedIds.size > 0 && selectedIds.size < filteredSongs.length}
                              checked={filteredSongs.length > 0 && selectedIds.size === filteredSongs.length}
                              onChange={handleSelectAll}
                            />
                          </TableCell>
                        )}
                        <TableCell sx={{ fontWeight: 600, width: 50 }}>{t("playlists:table_hash")}</TableCell>
                        {canChangeSongs && <TableCell sx={{ fontWeight: 600, width: 40 }} />}
                        <TableCell sx={{ fontWeight: 600, width: 50 }} />
                        <TableCell sx={{ fontWeight: 600 }}>{t("playlists:table_title")}</TableCell>
                        <TableCell sx={{ fontWeight: 600 }}>{t("playlists:table_artist")}</TableCell>
                        <TableCell sx={{ fontWeight: 600 }}>{t("playlists:table_album")}</TableCell>
                        <TableCell sx={{ fontWeight: 600 }}>{t("playlists:table_duration")}</TableCell>
                        {canChangeSongs && <TableCell sx={{ fontWeight: 600, width: 50, pr: 4 }} />}
                      </TableRow>
                    </TableHead>
                    <TableBody>
                      {filteredSongs.length > 0 ? (
                        filteredSongs.map((s) => (
                          <SortablePlaylistSongRow
                            key={s.id}
                            song={s}
                            canEdit={canChangeSongs}
                            selected={selectedIds.has(s.song_id)}
                            onToggleSelect={() => handleSelectOne(s.song_id)}
                            onRemove={() =>
                              removeSong.mutate(s.song_id, {
                                onError: (err) => {
                                  reportHttpError(showError, err, "Failed to remove song from playlist");
                                },
                              })
                            }
                            removeDisabled={removeSong.isPending}
                          />
                        ))
                      ) : (
                        <TableRow>
                          <TableCell
                            colSpan={canChangeSongs ? 9 : 6}
                            align="center"
                            sx={{ py: 6, color: "text.secondary", pr: 4 }}
                          >
                            {t("songs:empty_search")}
                          </TableCell>
                        </TableRow>
                      )}
                    </TableBody>
                  </Table>
                </SortableContext>
              </DndContext>
              <TablePagination
                component="div"
                count={songTotal}
                page={page}
                onPageChange={(_, newPage) => setPage(newPage)}
                rowsPerPage={perPage}
                onRowsPerPageChange={(e) => {
                  setPerPage(parseInt(e.target.value, 10));
                  setPage(0);
                }}
                rowsPerPageOptions={[25, 50, 100]}
              />
            </TableContainer>
          )}
        </>
      )}

      {editOpen && (
        <PlaylistEditDialog
          playlist={playlist}
          isPending={updatePlaylist.isPending}
          onSave={(data) =>
            updatePlaylist.mutate(data, {
              onSuccess: () => setEditOpen(false),
              onError: (err) => {
                reportHttpError(showError, err, "Failed to update playlist");
              },
            })
          }
          onClose={() => setEditOpen(false)}
        />
      )}

      <AddSongsToPlaylistDialog open={addOpen} playlistId={id} onClose={() => setAddOpen(false)} />

      <SortSongsDialog
        open={sortOpen}
        isPending={sortSongs.isPending}
        onSort={(order) =>
          sortSongs.mutate(order, {
            onSuccess: () => {
              setSortOpen(false);
              showSnackbar(t("playlists:sort_done"), "success");
            },
            onError: (err) => {
              reportHttpError(showError, err, "Failed to sort playlist");
            },
          })
        }
        onClose={() => setSortOpen(false)}
      />

      <AddPlaylistToQueueDialog
        open={queueDialogOpen}
        stations={stations?.filter((station) => can("station.queue", station.id))}
        isPending={addToQueue.isPending}
        onAddToQueue={handleAddToQueue}
        onClose={() => setQueueDialogOpen(false)}
      />
    </Box>
  );
}
