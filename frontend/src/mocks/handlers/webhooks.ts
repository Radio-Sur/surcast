import { HttpResponse, http } from "msw";
import { fakeWebhook, fakeWebhookDelivery } from "@/mocks/data";
import type { SaveWebhook, Webhook, WebhookDelivery, WebhookEvent } from "@/types/webhooks";

let webhooks: Webhook[] = [];
let deliveries: WebhookDelivery[] = [];

export function resetWebhooksState() {
  webhooks = [];
  deliveries = [];
}

export function seedWebhooks(...seeded: Webhook[]) {
  webhooks = seeded;
}

/** The history of every webhook, latest first. */
export function seedWebhookDeliveries(...seeded: WebhookDelivery[]) {
  deliveries = seeded;
}

/** Hides secrets like the backend. */
function publicConfig({ kind, config }: SaveWebhook, current?: Webhook): Webhook["config"] {
  switch (kind) {
    case "generic": {
      const had = current?.kind === "generic" && current.config.has_secret;
      return { url: config.url ?? "", has_secret: config.secret === undefined ? had : config.secret !== "" };
    }
    case "telegram":
      return { chat_id: config.chat_id ?? "", has_token: true };
    case "tunein":
      return {
        partner_id: config.partner_id ?? "",
        station_key_id: config.station_key_id ?? "",
        has_partner_key: true,
      };
    default:
      return { has_url: true };
  }
}

const notFound = () => HttpResponse.json({ code: "NOT_FOUND", error: "NOT_FOUND" }, { status: 404 });

/** Stations and the server share one list; a test shows only one of them. */
export const webhooksHandlers = ["/api/stations/:id/webhooks", "/api/admin/webhooks"].flatMap((base) => [
  http.get(base, () => HttpResponse.json(webhooks)),

  http.post(base, async ({ params, request }) => {
    const { config: _, ...body } = (await request.clone().json()) as SaveWebhook;
    const config = publicConfig((await request.json()) as SaveWebhook);
    const webhook = fakeWebhook({ ...body, config, station_id: (params.id as string) ?? null } as Partial<Webhook>);
    webhooks = [...webhooks, webhook];
    return HttpResponse.json(webhook, { status: 201 });
  }),

  http.post(`${base}/preview`, async ({ request }) => {
    const { event_type, message } = (await request.json()) as { event_type: WebhookEvent; message: string };
    if (message.includes("{{nope}}")) return HttpResponse.json({ text: null, error: 'unknown tag "nope"' });
    const text = message.replaceAll("{{title}}", "Midnight Signal") || `Ready-made text for ${event_type}`;
    return HttpResponse.json({ text, error: null });
  }),

  http.put(`${base}/:webhookId`, async ({ params, request }) => {
    const current = webhooks.find((webhook) => webhook.id === params.webhookId);
    if (!current) return notFound();
    const body = (await request.json()) as Partial<SaveWebhook>;
    const config = body.config ? publicConfig(body as SaveWebhook, current) : current.config;
    const updated = { ...current, ...body, config } as Webhook;
    webhooks = webhooks.map((webhook) => (webhook.id === current.id ? updated : webhook));
    return HttpResponse.json(updated);
  }),

  http.delete(`${base}/:webhookId`, ({ params }) => {
    webhooks = webhooks.filter((webhook) => webhook.id !== params.webhookId);
    return new HttpResponse(null, { status: 204 });
  }),

  http.post(`${base}/:webhookId/test`, async ({ request }) => {
    const { event_type } = (await request.json()) as { event_type: WebhookEvent };
    return HttpResponse.json(fakeWebhookDelivery({ event_type }));
  }),

  http.get(`${base}/:webhookId/deliveries`, ({ request }) => {
    const query = new URL(request.url).searchParams;
    const [page, per_page] = [Number(query.get("page")), Number(query.get("per_page"))];
    const shown = deliveries.slice((page - 1) * per_page, page * per_page);
    return HttpResponse.json({ deliveries: shown, total: deliveries.length, page, per_page });
  }),
]);
