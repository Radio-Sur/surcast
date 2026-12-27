import type { QueryClient } from "@tanstack/react-query";
import { localTokenStorage } from "@/lib/token-storage";
import type { AuthResponse } from "@/types";

export const CURRENT_USER_KEY = ["auth", "me"] as const;

export function storeSession(queryClient: QueryClient, session: AuthResponse) {
  // The account goes first: publishing the access token starts loading it unless it is already there.
  queryClient.setQueryData(CURRENT_USER_KEY, session.user);
  localTokenStorage.setRefreshToken(session.refresh_token);
  localTokenStorage.setAccessToken(session.access_token);
}

/** What an access token says about itself, unchecked. Empty when it cannot be read. */
function readClaims(token: string | null): { sub?: string; exp?: number } {
  try {
    const [, payload] = (token ?? "").split(".");
    return JSON.parse(atob(payload.replace(/-/g, "+").replace(/_/g, "/"))) ?? {};
  } catch {
    return {};
  }
}

/** Whether an access token is past its time by the clock of this device. Only a hint: the server decides. */
export function hasExpired(token: string | null): boolean {
  const { exp } = readClaims(token);
  return exp !== undefined && exp * 1000 <= Date.now();
}

/** Whether both access tokens belong to one account. `false` when either is missing or cannot be read. */
export function isSameAccount(one: string | null, other: string | null): boolean {
  const { sub } = readClaims(one);
  return sub !== undefined && sub === readClaims(other).sub;
}

/** Ends the session on the server. Nobody waits for it: the panel forgets its tokens in any case. */
export function announceSignOut(token: string) {
  fetch("/api/auth/sign-out", {
    method: "POST",
    headers: { Authorization: `Bearer ${token}` },
    keepalive: true,
  }).catch(() => {});
}
