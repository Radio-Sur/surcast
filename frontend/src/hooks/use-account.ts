import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useAuth } from "@/hooks/use-auth";
import { accountService } from "@/lib/services/account";
import { CURRENT_USER_KEY, storeSession } from "@/lib/session";

export function useUpdateAccount() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: accountService.update,
    onSuccess: (user) => {
      queryClient.setQueryData(CURRENT_USER_KEY, user);
      queryClient.invalidateQueries({ queryKey: ["users"] });
    },
  });
}

/** Signs out every other session; this one continues with the returned tokens. */
export function useChangePassword() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: accountService.changePassword,
    onSuccess: (session) => {
      storeSession(queryClient, session);
      queryClient.invalidateQueries({ queryKey: ["sessions"] });
    },
  });
}

/** Where the account is signed in. */
export function useSessions() {
  return useQuery({
    queryKey: ["sessions"],
    queryFn: () => accountService.sessions(),
  });
}

/** For a session other than this one, which `logout` ends. */
export function useEndSession() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: accountService.endSession,
    // Also after a failure: the session may have ended by itself.
    onSettled: () => {
      queryClient.invalidateQueries({ queryKey: ["sessions"] });
    },
  });
}

/** Ends this session too. */
export function useSignOutEverywhere() {
  const { logout } = useAuth();

  return useMutation({
    mutationFn: accountService.signOutEverywhere,
    onSuccess: logout,
  });
}
