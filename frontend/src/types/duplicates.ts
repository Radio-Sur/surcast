import type { Validity } from "@/types/calendar";

export interface NamedReference {
  id: string;
  name: string;
}

export interface DuplicateCandidate extends Validity {
  id: string;
  title: string;
  artist: string;
  album: string;
  duration: number;
  file_path: string;
  /** Extension of the file. */
  format: string | null;
  file_size: number;
  bitrate_kbps: number | null;
  /** LUFS; `null` until the song was analyzed. */
  loudness: number | null;
  has_cover: boolean;
  missing_since: string | null;
  created_at: string;
  playlists: NamedReference[];
  /** Stations and plays as far as the account may see them. */
  stations: NamedReference[];
  plays: number;
}

export interface DuplicateGroup {
  kind: "same_audio" | "similar";
  suggested_id: string;
  songs: DuplicateCandidate[];
}

export interface DuplicatePage {
  groups: DuplicateGroup[];
  total: number;
  /** Songs whose audio was not compared yet. */
  unexamined: number;
  page: number;
  per_page: number;
}

export interface MergeSongs {
  keep: string;
  remove: string[];
}
