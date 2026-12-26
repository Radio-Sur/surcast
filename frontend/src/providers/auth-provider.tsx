import { useQuery, useQueryClient } from "@tanstack/react-query";
import { createContext, type ReactNode, useEffect, useSyncExternalStore } from "react";
import { httpClient } from "@/lib/api";
import { STORAGE_KEYS } from "@/lib/constants";
import { isHttpError } from "@/lib/is-http-error";
import { twoFactorService } from "@/lib/services/two-factor";
import { announceSignOut, CURRENT_USER_KEY, storeSession } from "@/lib/session";
import { localTokenStorage, subscribeToken } from "@/lib/token-storage";
import type { AuthResponse } from "@/types";
import type { CurrentUser } from "@/types/accounts";
import type { LoginResponse } from "@/types/two-factor";

interface AuthContextType {
  user: CurrentUser | null;
  isLoading: boolean;
  isAuthenticated: boolean;
  setupComplete: boolean | null;
  token: string | null;
  /** Resolves to a challenge when a code from the authenticator app is still needed, see `loginWithCode`. */
  login: (username: string, password: string) => Promise<string | null>;
  loginWithCode: (challenge: string, code: string) => Promise<void>;
  logout: () => void;
  refreshSetupStatus: () => Promise<void>;
}

export const AuthContext = createContext<AuthContextType | null>(null);

export function AuthProvider({ children }: { children: ReactNode }) {
  const queryClient = useQueryClient();
  const token = useSyncExternalStore(subscribeToken, localTokenStorage.getAccessToken);

  useEffect(() => {
    const changedInAnotherTab = (event: StorageEvent) => {
      if (event.key === STORAGE_KEYS.ACCESS_TOKEN || event.key === null) {
        void queryClient.resetQueries({ predicate: (query) => query.queryKey[0] !== "setup" });
      }
    };
    window.addEventListener("storage", changedInAnotherTab);
    return () => window.removeEventListener("storage", changedInAnotherTab);
  }, [queryClient]);

  const setupQuery = useQuery({
    queryKey: ["setup", "status"],
    queryFn: () => httpClient.get<{ setup_complete: boolean }>("/setup/status"),
    staleTime: Infinity,
    retry: false,
  });

  const meQuery = useQuery({
    queryKey: CURRENT_USER_KEY,
    queryFn: () => httpClient.get<CurrentUser>("/auth/me"),
    enabled: !!token,
    staleTime: 30_000,
    // Picks up roles an administrator changed in the meantime.
    refetchOnWindowFocus: true,
    retry: false,
  });

  const setupComplete = setupQuery.isSuccess ? setupQuery.data.setup_complete : setupQuery.isError ? false : null;

  const isInitializing = setupQuery.isPending || (!!token && meQuery.isLoading);

  const user = token ? (meQuery.data ?? null) : null;

  // A failed refresh of a known account ends the session only when the server rejects it, not on a lost connection.
  const sessionLost = meQuery.isLoadingError || (meQuery.isRefetchError && isHttpError(meQuery.error).status === 401);
  useEffect(() => {
    if (sessionLost) {
      console.warn("Failed to fetch current user, clearing session");
      localTokenStorage.clear();
    }
  }, [sessionLost]);

  useEffect(() => {
    if (!token) {
      queryClient.removeQueries({ predicate: (query) => query.queryKey[0] !== "setup" });
    }
  }, [token, queryClient]);

  const startSession = (session: AuthResponse) => {
    queryClient.removeQueries({ predicate: (query) => query.queryKey[0] !== "setup" });
    storeSession(queryClient, session);
  };

  return (
    <AuthContext.Provider
      value={{
        user,
        isLoading: isInitializing,
        isAuthenticated: !!user,
        setupComplete,
        token,
        login: async (username: string, password: string) => {
          const answer = await httpClient.post<LoginResponse>("/auth/login", { username, password });
          if ("two_factor_required" in answer) return answer.challenge;
          startSession(answer);
          return null;
        },
        loginWithCode: async (challenge: string, code: string) => {
          startSession(await twoFactorService.login(challenge, code));
        },
        logout: () => {
          if (token) announceSignOut(token);
          localTokenStorage.clear();
          queryClient.removeQueries({ predicate: (query) => query.queryKey[0] !== "setup" });
        },
        refreshSetupStatus: () => queryClient.invalidateQueries({ queryKey: ["setup", "status"] }),
      }}
    >
      {children}
    </AuthContext.Provider>
  );
}
