import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { usersService } from "@/lib/services/users";
import { CURRENT_USER_KEY } from "@/lib/session";
import type { UpdateUser } from "@/types/accounts";

export function useUsers() {
  return useQuery({
    queryKey: ["users"],
    queryFn: () => usersService.list(),
  });
}

/** Roles count their accounts, so both lists change together. */
function useInvalidateAccounts() {
  const queryClient = useQueryClient();
  return () => {
    queryClient.invalidateQueries({ queryKey: ["users"] });
    queryClient.invalidateQueries({ queryKey: ["roles"] });
  };
}

export function useCreateUser() {
  const invalidate = useInvalidateAccounts();
  return useMutation({
    mutationFn: usersService.create,
    onSuccess: invalidate,
  });
}

export function useUpdateUser() {
  const queryClient = useQueryClient();
  const invalidate = useInvalidateAccounts();

  return useMutation({
    mutationFn: ({ id, data }: { id: string; data: UpdateUser }) => usersService.update(id, data),
    onSuccess: () => {
      invalidate();
      queryClient.invalidateQueries({ queryKey: CURRENT_USER_KEY });
    },
  });
}

export function useDeleteUser() {
  const invalidate = useInvalidateAccounts();

  return useMutation({
    mutationFn: (id: string) => usersService.delete(id),
    onSuccess: invalidate,
  });
}
