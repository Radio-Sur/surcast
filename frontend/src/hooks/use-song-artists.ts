import { useState } from "react";
import { useDebouncedValue } from "@/hooks/use-debounced-value";
import { useArtistSplit } from "@/hooks/use-songs";
import { withArtist } from "@/lib/artists";
import type { Song } from "@/types";

/** Waits this long after the last key before a credit is split. */
const SPLIT_DELAY_MS = 300;

/**
 * How the list came about. `returned`: a manual list is split automatically
 * again; `replaced`: it is, because the credit changed; `emptied`: every
 * artist was removed, which the server takes for "automatic".
 */
export type SongArtistsState = "automatic" | "tags" | "manual" | "returned" | "replaced" | "emptied";

export interface SongArtists {
  names: string[];
  state: SongArtistsState;
  /** The list still belongs to an earlier text, so it must be neither changed nor saved. */
  pending: boolean;
  /** Nobody knows how the text will be split. Saving works all the same. */
  failed: boolean;
  /** A name that is typed but not added yet. Saving adds it, unless the list is `pending`. */
  adding: string;
  setAdding: (name: string) => void;
  correct: (names: string[]) => void;
  returnToAutomatic: () => void;
  keepManual: () => void;
  /** What the request says about the list; `undefined`: nothing. */
  toSave: string[] | undefined;
}

/** The artists of a song while its credit is edited. */
export function useSongArtists(song: Pick<Song, "artist" | "artists" | "artists_source">, credit: string): SongArtists {
  const [corrected, setCorrected] = useState<string[] | null>(null);
  const [returned, setReturned] = useState(false);
  const [adding, setAdding] = useState("");

  const wasManual = song.artists_source === "manual";
  const text = credit.trim();
  const settledText = useDebouncedValue(text, SPLIT_DELAY_MS);
  const settled = settledText === text;
  // The server splits the credit when it is another one, or when a manual list is given up.
  const splits = corrected === null && (text !== song.artist.trim() || (returned && wasManual));
  const split = useArtistSplit(settledText, { enabled: splits && settled });

  const asked = splits && text !== "";
  const failed = asked && settled && split.isError;
  const pending = asked && !failed && (!settled || split.isPlaceholderData || split.data === undefined);

  let names = song.artists;
  if (corrected) names = corrected;
  else if (splits && text === "") names = [];
  else if (failed) names = [text];
  else if (splits) names = split.data ?? song.artists;

  let state: SongArtistsState = "automatic";
  if (corrected) state = corrected.length > 0 ? "manual" : "emptied";
  else if (splits && wasManual) state = returned ? "returned" : "replaced";
  else if (!splits && song.artists_source !== "text") state = song.artists_source;

  // Together with the list of an earlier text, a new name would credit the wrong artists.
  const complete = pending ? names : withArtist(names, adding);
  const edited = corrected !== null || complete !== names;

  let toSave: string[] | undefined;
  if (edited && complete.length > 0) toSave = complete;
  else if (edited ? song.artists_source !== "text" : returned && wasManual) toSave = [];

  return {
    names,
    state,
    pending,
    failed,
    adding,
    setAdding,
    correct: setCorrected,
    returnToAutomatic: () => {
      setCorrected(null);
      setAdding("");
      setReturned(true);
    },
    keepManual: () => setCorrected(song.artists),
    toSave,
  };
}
