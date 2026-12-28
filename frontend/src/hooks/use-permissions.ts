import { useMemo } from "react";
import { useAuth } from "@/hooks/use-auth";
import type { CurrentUser, Permission, Permissions } from "@/types/accounts";

export interface AccountAccess {
  isAdmin: boolean;
  isDemo: boolean;
  /**
   * A permission on stations or playlists without an id means "on at least one".
   * `id` is the UUID, never the slug.
   */
  can: (permission: Permission, id?: string) => boolean;
}

const NOTHING: Permissions = {
  all: false,
  global: [],
  every_station: [],
  stations: {},
  every_playlist: [],
  playlists: {},
};

/** Mirrors the allowlist in the backend's `demo.rs`, which has the last word. */
const DEMO: Permissions = {
  all: false,
  global: ["library.view", "playlists.create"],
  every_station: [
    "station.view",
    "station.broadcast",
    "station.queue",
    "station.programming",
    "station.settings",
    "station.reports",
  ],
  stations: {},
  every_playlist: ["playlist.view", "playlist.songs", "playlist.edit", "playlist.delete"],
  playlists: {},
};

interface Grants {
  every: Permission[];
  single: Record<string, Permission[]>;
}

/** Where to look for a permission on stations or playlists. */
function grantsFor(permission: Permission, permissions: Permissions): Grants | null {
  if (permission.startsWith("station.")) return { every: permissions.every_station, single: permissions.stations };
  if (permission.startsWith("playlist.")) return { every: permissions.every_playlist, single: permissions.playlists };
  return null;
}

/** Any permission on a station or playlist includes viewing it. */
function includes(granted: Permission[], permission: Permission): boolean {
  return permission === "station.view" || permission === "playlist.view"
    ? granted.length > 0
    : granted.includes(permission);
}

export function accountAccess(user: CurrentUser | null): AccountAccess {
  const isAdmin = user?.role === "admin";
  const isDemo = user?.role === "demo";
  // The backend reports demo accounts as unrestricted, because their sandbox limits them instead.
  const permissions = isDemo ? DEMO : (user?.permissions ?? NOTHING);

  return {
    isAdmin,
    isDemo,
    can: (permission, id) => {
      if (isAdmin || permissions.all) return true;
      const grants = grantsFor(permission, permissions);
      if (!grants) return includes(permissions.global, permission);
      if (includes(grants.every, permission)) return true;
      if (id !== undefined) return includes(grants.single[id] ?? [], permission);
      return Object.values(grants.single).some((granted) => includes(granted, permission));
    },
  };
}

export function usePermissions(): AccountAccess {
  const { user } = useAuth();
  return useMemo(() => accountAccess(user), [user]);
}
