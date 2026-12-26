import type { HttpHandler } from "msw";

export const webhooksHandlers: HttpHandler[] = [];

export function resetWebhooksState() {}
