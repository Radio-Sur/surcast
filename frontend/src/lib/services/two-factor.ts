import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type { AuthResponse } from "@/types";
import type { RecoveryCodes, TwoFactorEnabled, TwoFactorSetup, TwoFactorStatus } from "@/types/two-factor";

export function createTwoFactorService(client: HttpClient) {
  return {
    login: (challenge: string, code: string) =>
      client.post<AuthResponse>("/auth/login/two-factor", { challenge, code }),
    status: () => client.get<TwoFactorStatus>("/account/two-factor"),
    setup: (password: string) => client.post<TwoFactorSetup>("/account/two-factor/setup", { password }),
    enable: (code: string) => client.post<TwoFactorEnabled>("/account/two-factor/enable", { code }),
    disable: (data: { password: string; code: string }) => client.post<void>("/account/two-factor/disable", data),
    renewRecoveryCodes: (code: string) => client.post<RecoveryCodes>("/account/two-factor/recovery-codes", { code }),
    reset: (userId: string) => client.delete(`/users/${userId}/two-factor`),
  };
}

export const twoFactorService = createTwoFactorService(httpClient);
