import { useQuery, useQueryClient } from "@tanstack/react-query";
import { createContext, type ReactNode, useEffect, useSyncExternalStore } from "react";
import { httpClient } from "@/lib/api";
import { STORAGE_KEYS } from "@/lib/constants";
import { isHttpError } from "@/lib/is-http-error";
import { twoFactorService } from "@/lib/services/two-factor";
import { announceSignOut, CURRENT_USER_KEY, isSameAccount, storeSession } from "@/lib/session";
import { localTokenStorage, subscribeToken } from "@/lib/token-storage";
import type { AuthResponse } from "@/types";
import type { CurrentUser } from "@/types/accounts";
import type { LoginResponse } from "@/types/two-factor";

interface AuthContextType {
  user: CurrentUser | null;
  isLoading: boolean;
  isAuthenticated: boolean;
  /** Why the signed-in account could not be loaded, while the session may still be fine. */
  accountError: unknown;
  retryAccount: () => void;
  setupComplete: boolean | null;
  token: string | null;
  /** Resolves to a challenge when a code from the authenticator app is still needed, see `loginWithCode`. */
  login: (username: string, password: string) => Promise<string | null>;
  loginWithCode: (challenge: string, code: string) => Promise<void>;
  logout: () => void;
  /** Creates the first account and signs it in. */
  setUp: (username: string, password: string) => Promise<void>;
  refreshSetupStatus: () => Promise<void>;
}

export const AuthContext = createContext<AuthContextType | null>(null);

export function AuthProvider({ children }: { children: ReactNode }) {
  const queryClient = useQueryClient();
  const token = useSyncExternalStore(subscribeToken, localTokenStorage.getAccessToken);

  useEffect(() => {
    const changedInAnotherTab = (event: StorageEvent) => {
      const accessToken = event.key === STORAGE_KEYS.ACCESS_TOKEN;
      if (!accessToken && event.key !== null) return;
      // A renewed token changes nothing on the page, and a reset would unmount it with everything typed into it.
      if (accessToken && isSameAccount(event.oldValue, event.newValue)) return;
      void queryClient.resetQueries({ predicate: (query) => query.queryKey[0] !== "setup" });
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

  // Only a rejection that a renewed token did not help against ends the session, not a server that is out of reach.
  const sessionLost = meQuery.isError && isHttpError(meQuery.error).status === 401;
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

  const refreshSetupStatus = () => queryClient.invalidateQueries({ queryKey: ["setup", "status"] });

  return (
    <AuthContext.Provider
      value={{
        user,
        isLoading: isInitializing,
        isAuthenticated: !!user,
        accountError: token && meQuery.isLoadingError && !sessionLost ? meQuery.error : null,
        retryAccount: () => void meQuery.refetch(),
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
        setUp: async (username: string, password: string) => {
          startSession(await httpClient.post<AuthResponse>("/setup/init", { username, password }));
          await refreshSetupStatus();
        },
        refreshSetupStatus,
      }}
    >
      {children}
    </AuthContext.Provider>
  );
}
