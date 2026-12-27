import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type { AuthResponse } from "@/types";
import type { AccountSession, CurrentUser } from "@/types/accounts";

export function createAccountService(client: HttpClient) {
  return {
    update: (data: { display_name: string }) => client.put<CurrentUser>("/account", data),
    changePassword: (data: { current_password: string; new_password: string }) =>
      client.put<AuthResponse>("/account/password", data),
    sessions: () => client.get<AccountSession[]>("/account/sessions"),
    endSession: (id: string) => client.delete(`/account/sessions/${id}`),
    signOutEverywhere: () => client.post<void>("/account/sign-out-everywhere"),
  };
}

export const accountService = createAccountService(httpClient);
