import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type { ApiKey, ApiKeyCreated, CreateApiKey, Scope, UpdateApiKey } from "@/types/api-keys";

export function createApiKeysService(client: HttpClient) {
  return {
    list: () => client.get<ApiKey[]>("/api-keys"),
    /** The scopes the account can give to a token. */
    usableScopes: () => client.get<Scope[]>("/api-keys/scopes"),
    create: (data: CreateApiKey) => client.post<ApiKeyCreated>("/api-keys", data),
    update: (id: string, data: UpdateApiKey) => client.put<ApiKey>(`/api-keys/${id}`, data),
    delete: (id: string) => client.delete(`/api-keys/${id}`),
  };
}

export const apiKeysService = createApiKeysService(httpClient);
