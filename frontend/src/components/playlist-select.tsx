import MenuItem from "@mui/material/MenuItem";
import TextField, { type TextFieldProps } from "@mui/material/TextField";
import { useTranslation } from "react-i18next";
import type { Playlist } from "@/types";

interface Props extends Omit<TextFieldProps, "select" | "children" | "value" | "onChange"> {
  playlists: Playlist[];
  value: string | null;
  /** What was saved before, to name a playlist the account may not see. */
  saved?: { playlist_id: string | null; playlist_name?: string | null } | null;
  /** Offers to choose none, under this name. */
  none?: string;
  nameOf?: (playlist: Playlist) => string;
  onChange: (playlistId: string) => void;
}

/**
 * Chooses one of the playlists the account may see. One chosen before stays,
 * even if the account may not see it.
 */
export function PlaylistSelect({
  playlists,
  value,
  saved,
  none,
  nameOf = ({ name }) => name,
  onChange,
  ...field
}: Props) {
  const { t } = useTranslation("playlists");
  const isHidden = !!value && !playlists.some(({ id }) => id === value);
  return (
    <TextField {...field} select value={value ?? ""} onChange={(e) => onChange(e.target.value)}>
      {none !== undefined && <MenuItem value="">{none}</MenuItem>}
      {isHidden && (
        <MenuItem value={value}>{(saved?.playlist_id === value && saved.playlist_name) || t("chosen_before")}</MenuItem>
      )}
      {playlists.map((playlist) => (
        <MenuItem key={playlist.id} value={playlist.id}>
          {nameOf(playlist)}
        </MenuItem>
      ))}
    </TextField>
  );
}
