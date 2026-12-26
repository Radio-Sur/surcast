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

/** For the activity log. Nobody waits for it: the panel forgets its tokens in any case. */
export function announceSignOut(token: string) {
  fetch("/api/auth/sign-out", {
    method: "POST",
    headers: { Authorization: `Bearer ${token}` },
    keepalive: true,
  }).catch(() => {});
}
