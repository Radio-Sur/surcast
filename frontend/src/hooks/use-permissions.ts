import { useMemo } from "react";
import { useAuth } from "@/hooks/use-auth";
import type { CurrentUser, GlobalPermission, Permissions, StationPermission } from "@/types/accounts";

export interface AccountAccess {
  isAdmin: boolean;
  isDemo: boolean;
  /**
   * A station permission without a station means "on at least one station".
   * `stationId` is the UUID, never the slug.
   */
  can: (permission: GlobalPermission | StationPermission, stationId?: string) => boolean;
}

const NOTHING: Permissions = { all: false, global: [], every_station: [], stations: {} };

/** Mirrors the allowlist in the backend's `demo.rs`, which has the last word. */
const DEMO: Permissions = {
  all: false,
  global: ["library.view", "playlists.edit"],
  every_station: [
    "station.view",
    "station.broadcast",
    "station.queue",
    "station.programming",
    "station.settings",
    "station.reports",
  ],
  stations: {},
};

function isStationPermission(permission: GlobalPermission | StationPermission): permission is StationPermission {
  return permission.startsWith("station.");
}

/** Any station permission includes viewing the station. */
function grants(granted: StationPermission[], permission: StationPermission): boolean {
  return permission === "station.view" ? granted.length > 0 : granted.includes(permission);
}

export function accountAccess(user: CurrentUser | null): AccountAccess {
  const isAdmin = user?.role === "admin";
  const isDemo = user?.role === "demo";
  // The backend reports demo accounts as unrestricted, because their sandbox limits them instead.
  const permissions = isDemo ? DEMO : (user?.permissions ?? NOTHING);

  return {
    isAdmin,
    isDemo,
    can: (permission, stationId) => {
      if (isAdmin || permissions.all) return true;
      if (!isStationPermission(permission)) return permissions.global.includes(permission);
      if (grants(permissions.every_station, permission)) return true;
      if (stationId !== undefined) return grants(permissions.stations[stationId] ?? [], permission);
      return Object.values(permissions.stations).some((granted) => grants(granted, permission));
    },
  };
}

export function usePermissions(): AccountAccess {
  const { user } = useAuth();
  return useMemo(() => accountAccess(user), [user]);
}
