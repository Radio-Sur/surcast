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
