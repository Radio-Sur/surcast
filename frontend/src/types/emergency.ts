/** Songs that are heard when a started station delivers nothing. */
export interface EmergencyAudio {
  enabled: boolean;
  /** `null` also after the playlist was deleted. */
  playlist_id: string | null;
  after_seconds: number;
}

/** The song that is heard instead of the queue. */
export interface EmergencyStatus {
  song_id: string;
  title: string;
  artist: string;
  artists: string[];
  album: string;
  duration: number;
  has_cover: boolean;
  started_at: string;
}
