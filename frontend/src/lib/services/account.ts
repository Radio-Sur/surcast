import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type { AuthResponse } from "@/types";
import type { CurrentUser } from "@/types/accounts";

export function createAccountService(client: HttpClient) {
  return {
    update: (data: { display_name: string }) => client.put<CurrentUser>("/account", data),
    changePassword: (data: { current_password: string; new_password: string }) =>
      client.put<AuthResponse>("/account/password", data),
    signOutEverywhere: () => client.post<void>("/account/sign-out-everywhere"),
  };
}

export const accountService = createAccountService(httpClient);
