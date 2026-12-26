import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { rolesService } from "@/lib/services/roles";
import type { SaveRole } from "@/types/accounts";

export function useRoles() {
  return useQuery({
    queryKey: ["roles"],
    queryFn: () => rolesService.list(),
  });
}

/** Creates a role, or replaces the one with the given id. */
export function useSaveRole() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: ({ id, data }: { id?: string; data: SaveRole }) =>
      id ? rolesService.update(id, data) : rolesService.create(data),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["roles"] });
    },
  });
}

export function useDeleteRole() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: (id: string) => rolesService.delete(id),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["roles"] });
      queryClient.invalidateQueries({ queryKey: ["users"] });
    },
  });
}
