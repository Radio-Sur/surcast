import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type { Role, SaveRole } from "@/types/accounts";

export function createRolesService(client: HttpClient) {
  return {
    list: () => client.get<Role[]>("/roles"),
    create: (data: SaveRole) => client.post<Role>("/roles", data),
    update: (id: string, data: SaveRole) => client.put<Role>(`/roles/${id}`, data),
    delete: (id: string) => client.delete(`/roles/${id}`),
  };
}

export const rolesService = createRolesService(httpClient);
