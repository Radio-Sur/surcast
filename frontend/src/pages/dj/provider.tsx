import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createContext, type ReactNode, useContext, useMemo, useState, useSyncExternalStore } from "react";
import type { DjCredentials } from "@/types/dj";
import { djService } from "./service";
import { djToken } from "./token";

interface DjContextValue {
  token: string | null;
  /** The server ended the last session: it expired, or the account was changed. */
  sessionEnded: boolean;
  signIn: (credentials: DjCredentials) => Promise<void>;
  signOut: () => void;
}

const DjContext = createContext<DjContextValue | null>(null);

function Queries({ children }: { children: ReactNode }) {
  // The page asks again every few seconds anyway.
  const [client] = useState(() => new QueryClient({ defaultOptions: { queries: { retry: false } } }));
  return <QueryClientProvider client={client}>{children}</QueryClientProvider>;
}

export function DjProvider({ children }: { children: ReactNode }) {
  const token = useSyncExternalStore(djToken.subscribe, djToken.get);
  const sessionEnded = useSyncExternalStore(djToken.subscribe, djToken.hasEnded);
  const value = useMemo(
    () => ({
      token,
      sessionEnded,
      signIn: async (credentials: DjCredentials) => {
        const session = await djService.login(credentials);
        djToken.set(session.token);
      },
      signOut: () => {
        const current = djToken.get();
        djToken.clear();
        if (current) djService.logout(current);
      },
    }),
    [token, sessionEnded],
  );

  return (
    <DjContext.Provider value={value}>
      {/* Every session starts with nothing loaded. */}
      <Queries key={token}>{children}</Queries>
    </DjContext.Provider>
  );
}

export function useDj() {
  const context = useContext(DjContext);
  if (!context) throw new Error("useDj must be used within a DjProvider");
  return context;
}
