import { HttpResponse, http } from "msw";
import { fakeUser } from "@/mocks/accounts";
import type { CreateUser, UpdateUser, User } from "@/types/accounts";

const users = new Map<string, User>();

export function seedUsers(...seed: User[]) {
  users.clear();
  for (const user of seed) users.set(user.id, user);
}

export const usersHandlers = [
  http.get("/api/users", () => {
    return HttpResponse.json(Array.from(users.values()));
  }),

  http.post("/api/users", async ({ request }) => {
    const { password: _password, ...body } = (await request.json()) as CreateUser;
    if (Array.from(users.values()).some((user) => user.username === body.username)) {
      return HttpResponse.json(
        { code: "USERNAME_TAKEN", error: "Username already exists", category: "conflict" },
        { status: 409 },
      );
    }
    const user = fakeUser({ id: `user-${users.size + 1}`, ...body });
    users.set(user.id, user);
    return HttpResponse.json(user, { status: 201 });
  }),

  http.put("/api/users/:id", async ({ params, request }) => {
    const { password: _password, ...body } = (await request.json()) as UpdateUser;
    const user = users.get(params.id as string);
    if (!user) return HttpResponse.json({ error: "Not found" }, { status: 404 });
    const updated = { ...user, ...body };
    users.set(user.id, updated);
    return HttpResponse.json(updated);
  }),

  http.delete("/api/users/:id/two-factor", ({ params }) => {
    const user = users.get(params.id as string);
    if (!user) return HttpResponse.json({ error: "Not found" }, { status: 404 });
    users.set(user.id, { ...user, two_factor_enabled: false });
    return new HttpResponse(null, { status: 204 });
  }),

  http.delete("/api/users/:id", ({ params }) => {
    users.delete(params.id as string);
    return new HttpResponse(null, { status: 204 });
  }),
];
