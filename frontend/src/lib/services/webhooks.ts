import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type {
  SaveWebhook,
  Webhook,
  WebhookDelivery,
  WebhookDeliveryPage,
  WebhookEvent,
  WebhookPreview,
} from "@/types/webhooks";

/** A station, or `null` for the webhooks of the whole server. */
export type WebhookOwner = string | null;

export function createWebhooksService(client: HttpClient) {
  const base = (owner: WebhookOwner) => (owner === null ? "/admin/webhooks" : `/stations/${owner}/webhooks`);
  return {
    list: (owner: WebhookOwner) => client.get<Webhook[]>(base(owner)),
    create: (owner: WebhookOwner, data: SaveWebhook) => client.post<Webhook>(base(owner), data),
    update: (owner: WebhookOwner, id: string, data: Partial<SaveWebhook>) =>
      client.put<Webhook>(`${base(owner)}/${id}`, data),
    delete: (owner: WebhookOwner, id: string) => client.delete(`${base(owner)}/${id}`),
    test: (owner: WebhookOwner, id: string, event: WebhookEvent) =>
      client.post<WebhookDelivery>(`${base(owner)}/${id}/test`, { event_type: event }),
    deliveries: (owner: WebhookOwner, id: string, page: number, perPage: number) =>
      client.get<WebhookDeliveryPage>(`${base(owner)}/${id}/deliveries?page=${page}&per_page=${perPage}`),
    preview: (owner: WebhookOwner, event: WebhookEvent, message: string) =>
      client.post<WebhookPreview>(`${base(owner)}/preview`, { event_type: event, message }),
  };
}

export const webhooksService = createWebhooksService(httpClient);
