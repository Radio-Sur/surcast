import { keepPreviousData, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useDebouncedValue } from "@/hooks/use-debounced-value";
import { type WebhookOwner, webhooksService } from "@/lib/services/webhooks";
import type { SaveWebhook, WebhookEvent } from "@/types/webhooks";

const STATE_POLL_MS = 10_000;
const PREVIEW_DELAY_MS = 400;

/** Webhooks with the state of their last delivery, kept fresh while the caller is shown. */
export function useWebhooks(owner: WebhookOwner) {
  return useQuery({
    queryKey: ["webhooks", owner],
    queryFn: () => webhooksService.list(owner),
    refetchInterval: STATE_POLL_MS,
  });
}

export function useWebhookDeliveries(owner: WebhookOwner, id: string, page: number, perPage: number) {
  return useQuery({
    queryKey: ["webhooks", owner, id, "deliveries", page, perPage],
    queryFn: () => webhooksService.deliveries(owner, id, page, perPage),
    placeholderData: keepPreviousData,
    refetchInterval: STATE_POLL_MS,
  });
}

/** Creates a webhook, or updates the one with the given `id`. */
export function useSaveWebhook(owner: WebhookOwner) {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: (request: { id: string; data: Partial<SaveWebhook> } | { id?: undefined; data: SaveWebhook }) =>
      request.id === undefined
        ? webhooksService.create(owner, request.data)
        : webhooksService.update(owner, request.id, request.data),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["webhooks", owner] }),
  });
}

export function useDeleteWebhook(owner: WebhookOwner) {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: (id: string) => webhooksService.delete(owner, id),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["webhooks", owner] }),
  });
}

/** Resolves with the delivery, also when the target refused it. */
export function useTestWebhook(owner: WebhookOwner) {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: ({ id, event }: { id: string; event: WebhookEvent }) => webhooksService.test(owner, id, event),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["webhooks", owner] }),
  });
}

/** The message for a made-up event, a moment after the last change. */
export function useWebhookPreview(owner: WebhookOwner, event: WebhookEvent, message: string) {
  const settled = useDebouncedValue(message, PREVIEW_DELAY_MS);

  return useQuery({
    queryKey: ["webhook-preview", owner, event, settled],
    queryFn: () => webhooksService.preview(owner, event, settled),
    placeholderData: keepPreviousData,
  });
}
