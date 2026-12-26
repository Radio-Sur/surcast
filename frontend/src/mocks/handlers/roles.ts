import { HttpResponse, http } from "msw";
import { fakeRole } from "@/mocks/accounts";
import type { Role, SaveRole } from "@/types/accounts";

const roles = new Map<string, Role>();

export function seedRoles(...seed: Role[]) {
  roles.clear();
  for (const role of seed) roles.set(role.id, role);
}

function nameTaken(name: string, exceptId?: string) {
  return Array.from(roles.values()).some((role) => role.name === name && role.id !== exceptId);
}

const conflict = () =>
  HttpResponse.json(
    { code: "ROLE_NAME_TAKEN", error: "Role name already exists", category: "conflict" },
    { status: 409 },
  );

export const rolesHandlers = [
  http.get("/api/roles", () => HttpResponse.json(Array.from(roles.values()))),

  http.post("/api/roles", async ({ request }) => {
    const body = (await request.json()) as SaveRole;
    if (nameTaken(body.name)) return conflict();
    const role = fakeRole({ ...body, id: `role-${roles.size + 1}` });
    roles.set(role.id, role);
    return HttpResponse.json(role, { status: 201 });
  }),

  http.put("/api/roles/:id", async ({ params, request }) => {
    const body = (await request.json()) as SaveRole;
    const role = roles.get(params.id as string);
    if (!role) return HttpResponse.json({ error: "Not found" }, { status: 404 });
    if (nameTaken(body.name, role.id)) return conflict();
    const updated = { ...role, ...body };
    roles.set(role.id, updated);
    return HttpResponse.json(updated);
  }),

  http.delete("/api/roles/:id", ({ params }) => {
    roles.delete(params.id as string);
    return new HttpResponse(null, { status: 204 });
  }),
];
