import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type { CreateUser, UpdateUser, User } from "@/types/accounts";

export function createUsersService(client: HttpClient) {
  return {
    list: () => client.get<User[]>("/users"),
    create: (data: CreateUser) => client.post<User>("/users", data),
    update: (id: string, data: UpdateUser) => client.put<User>(`/users/${id}`, data),
    delete: (id: string) => client.delete(`/users/${id}`),
  };
}

export const usersService = createUsersService(httpClient);
