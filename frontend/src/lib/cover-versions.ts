import { useSyncExternalStore } from "react";

const versions = new Map<string, number>();
const listeners = new Set<() => void>();

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Loads the covers of these songs again wherever they are shown. A page does not ask twice for the same address. */
export function renewCovers(songIds: string[]) {
  for (const id of songIds) versions.set(id, (versions.get(id) ?? 0) + 1);
  for (const listener of listeners) listener();
}

/** How often the cover was replaced since the page was opened. */
export function useCoverVersion(songId: string) {
  return useSyncExternalStore(subscribe, () => versions.get(songId) ?? 0);
}
