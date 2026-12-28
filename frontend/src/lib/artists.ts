/** Names that differ in case only are the same artist, as on the server. */
export const artistKey = (name: string) => name.trim().toLowerCase();

/**
 * Appends a name exactly as it was typed: commas and slashes are part of it.
 * Without a name, or with one that is on the list, the list itself comes back.
 */
export function withArtist(names: string[], added: string): string[] {
  const name = added.trim();
  const key = artistKey(name);
  return name === "" || names.some((other) => artistKey(other) === key) ? names : [...names, name];
}

/** The renamed entry takes the place of another one with that name. */
export function withRenamedArtist(names: string[], from: string, to: string): string[] {
  const name = to.trim();
  if (name === "" || name === from) return names;
  const key = artistKey(name);
  return names.flatMap((other) => {
    if (other === from) return [name];
    return artistKey(other) === key ? [] : [other];
  });
}

/** Where a song is listed by artist: under each of its artists, or under "" without any. */
export function artistEntries({ artists }: { artists: string[] }): string[] {
  return artists.length > 0 ? artists : [""];
}

/** Songs by `artistKey`; one with several artists counts for each of them. */
export function countSongsByArtist(songs: { artists: string[] }[]): Map<string, number> {
  const counts = new Map<string, number>();
  for (const song of songs) {
    for (const name of artistEntries(song)) {
      const key = artistKey(name);
      counts.set(key, (counts.get(key) ?? 0) + 1);
    }
  }
  return counts;
}
