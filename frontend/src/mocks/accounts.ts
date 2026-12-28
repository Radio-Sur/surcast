import type { AuthResponse } from "@/types";
import type { AccountSession, CurrentUser, Role, User } from "@/types/accounts";

export function fakeUser(overrides?: Partial<User>): User {
  return {
    id: "1",
    username: "admin",
    display_name: "",
    role: "admin",
    is_active: true,
    last_login_at: null,
    created_at: "2026-01-01T00:00:00Z",
    role_ids: [],
    two_factor_enabled: false,
    ...overrides,
  };
}

export function fakeCurrentUser(overrides?: Partial<CurrentUser>): CurrentUser {
  const user = fakeUser(overrides);
  return {
    ...user,
    // Like the backend, which restricts demo accounts by other means.
    permissions: {
      all: user.role !== "user",
      global: [],
      every_station: [],
      stations: {},
      every_playlist: [],
      playlists: {},
    },
    ...overrides,
  };
}

export function fakeAuthResponse(overrides?: Partial<CurrentUser>): AuthResponse {
  return {
    access_token: "mock-access-token",
    refresh_token: "mock-refresh-token",
    user: fakeCurrentUser(overrides),
  };
}

export function fakeSession(overrides?: Partial<AccountSession>): AccountSession {
  return {
    id: "session-1",
    created_at: "2026-01-01T00:00:00Z",
    last_used_at: "2026-01-02T00:00:00Z",
    expires_at: "2026-01-09T00:00:00Z",
    user_agent: "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0",
    address: "192.0.2.1",
    current: true,
    ...overrides,
  };
}

export function fakeRole(overrides?: Partial<Role>): Role {
  return {
    id: "role-1",
    name: "Presenter",
    description: "",
    permissions: [],
    all_stations_permissions: [],
    stations: [],
    all_playlists_permissions: [],
    playlists: [],
    user_count: 0,
    ...overrides,
  };
}
