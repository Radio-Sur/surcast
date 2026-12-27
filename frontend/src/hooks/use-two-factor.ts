import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { twoFactorService } from "@/lib/services/two-factor";
import { CURRENT_USER_KEY, storeSession } from "@/lib/session";

const TWO_FACTOR_KEY = ["two-factor"] as const;

export function useTwoFactor() {
  return useQuery({
    queryKey: TWO_FACTOR_KEY,
    queryFn: () => twoFactorService.status(),
  });
}

export function useSetupTwoFactor() {
  return useMutation({ mutationFn: twoFactorService.setup });
}

/** Signs out every other session; this one continues with the returned tokens. */
export function useEnableTwoFactor() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: twoFactorService.enable,
    onSuccess: ({ recovery_codes: _codes, ...session }) => {
      storeSession(queryClient, session);
      queryClient.invalidateQueries({ queryKey: TWO_FACTOR_KEY });
      queryClient.invalidateQueries({ queryKey: ["sessions"] });
      queryClient.invalidateQueries({ queryKey: ["users"] });
    },
  });
}

export function useDisableTwoFactor() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: twoFactorService.disable,
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: TWO_FACTOR_KEY });
      queryClient.invalidateQueries({ queryKey: CURRENT_USER_KEY });
      queryClient.invalidateQueries({ queryKey: ["users"] });
    },
  });
}

export function useRenewRecoveryCodes() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: twoFactorService.renewRecoveryCodes,
    onSuccess: () => queryClient.invalidateQueries({ queryKey: TWO_FACTOR_KEY }),
  });
}

/** For administrators, on the account of someone else. */
export function useResetTwoFactor() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: twoFactorService.reset,
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["users"] }),
  });
}
