import { HttpResponse, http } from "msw";
import { SCOPE_AREAS, scopeOf } from "@/lib/token-scopes";
import { fakeApiKey } from "@/mocks/data";
import type { ApiKey, CreateApiKey, Scope, UpdateApiKey } from "@/types/api-keys";

export const ALL_SCOPES: Scope[] = [
  "metadata:read",
  ...SCOPE_AREAS.flatMap(({ name, levels }) => levels.flatMap((level) => scopeOf(name, level) ?? [])),
  "library:delete",
];

const apiKeys = new Map<string, ApiKey>();

export function seedApiKeys(...seed: ApiKey[]) {
  apiKeys.clear();
  for (const key of seed) apiKeys.set(key.id, key);
}

const notFound = () =>
  HttpResponse.json({ code: "NOT_FOUND", error: "API token not found", category: "not_found" }, { status: 404 });

export const apiKeysHandlers = [
  http.get("/api/api-keys", () => HttpResponse.json(Array.from(apiKeys.values()))),

  http.get("/api/api-keys/scopes", () => HttpResponse.json(ALL_SCOPES)),

  http.post("/api/api-keys", async ({ request }) => {
    const key = fakeApiKey((await request.json()) as CreateApiKey);
    apiKeys.set(key.id, key);
    return HttpResponse.json({ ...key, key: `sur_secret_${key.id}` }, { status: 201 });
  }),

  http.put("/api/api-keys/:id", async ({ params, request }) => {
    const existing = apiKeys.get(params.id as string);
    if (!existing) return notFound();
    const updated = { ...existing, ...((await request.json()) as UpdateApiKey) };
    apiKeys.set(existing.id, updated);
    return HttpResponse.json(updated);
  }),

  http.delete("/api/api-keys/:id", ({ params }) =>
    apiKeys.delete(params.id as string) ? new HttpResponse(null, { status: 204 }) : notFound(),
  ),
];
