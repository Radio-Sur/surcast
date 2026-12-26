import { describe, expect, it } from "vitest";
import { accountAccess } from "@/hooks/use-permissions";
import { fakeCurrentUser } from "@/mocks/accounts";
import type { Permissions } from "@/types/accounts";

const MINE = "station-mine";
const OTHER = "station-other";

function accessWith(permissions: Partial<Permissions>) {
  return accountAccess(
    fakeCurrentUser({
      role: "user",
      permissions: { all: false, global: [], every_station: [], stations: {}, ...permissions },
    }),
  );
}

describe("accountAccess", () => {
  it("lets administrators do everything", () => {
    const { can, isAdmin, isDemo } = accountAccess(fakeCurrentUser({ role: "admin" }));
    expect([isAdmin, isDemo]).toEqual([true, false]);
    expect(can("system.settings")).toBe(true);
    expect(can("station.delete", MINE)).toBe(true);
  });

  it("allows nothing without a role or a signed-in account", () => {
    for (const { can } of [accessWith({}), accountAccess(null)]) {
      expect(can("library.view")).toBe(false);
      expect(can("station.view")).toBe(false);
      expect(can("station.view", MINE)).toBe(false);
    }
  });

  it("limits a station permission to its station and includes viewing it", () => {
    const { can } = accessWith({ stations: { [MINE]: ["station.queue"] } });
    expect(can("station.queue", MINE)).toBe(true);
    expect(can("station.view", MINE)).toBe(true);
    expect(can("station.broadcast", MINE)).toBe(false);
    expect(can("station.queue", OTHER)).toBe(false);
    expect(can("station.view", OTHER)).toBe(false);
  });

  it("asks for at least one station when none is given", () => {
    const { can } = accessWith({ stations: { [OTHER]: [], [MINE]: ["station.reports"] } });
    expect(can("station.reports")).toBe(true);
    expect(can("station.view")).toBe(true);
    expect(can("station.queue")).toBe(false);
  });

  it("does not take an empty grant for access", () => {
    const { can } = accessWith({ stations: { [MINE]: [] } });
    expect(can("station.view")).toBe(false);
    expect(can("station.view", MINE)).toBe(false);
  });

  it("applies permissions for every station to stations it was not told about", () => {
    const { can } = accessWith({ every_station: ["station.programming"] });
    expect(can("station.programming", "created-later")).toBe(true);
    expect(can("station.view", "created-later")).toBe(true);
    expect(can("station.delete", "created-later")).toBe(false);
  });

  it("does not take creating stations for a permission on a station", () => {
    const { can } = accessWith({ global: ["stations.create"] });
    expect(can("stations.create")).toBe(true);
    expect(can("station.view")).toBe(false);
  });

  it("restricts demo accounts although the backend reports them as unrestricted", () => {
    const { can, isAdmin, isDemo } = accountAccess(
      fakeCurrentUser({ role: "demo", permissions: { all: true, global: [], every_station: [], stations: {} } }),
    );
    expect([isAdmin, isDemo]).toEqual([false, true]);
    expect(can("library.view")).toBe(true);
    expect(can("playlists.edit")).toBe(true);
    expect(can("station.queue", MINE)).toBe(true);
    expect(can("library.edit")).toBe(false);
    expect(can("stations.create")).toBe(false);
    expect(can("system.settings")).toBe(false);
    expect(can("station.delete", MINE)).toBe(false);
  });
});
