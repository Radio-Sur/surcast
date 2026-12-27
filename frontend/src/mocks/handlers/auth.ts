import { HttpResponse, http } from "msw";
import { fakeAuthResponse, fakeCurrentUser, fakeSession } from "@/mocks/accounts";
import type { AccountSession } from "@/types/accounts";

let setupComplete = false;
let sessions: AccountSession[] = [fakeSession()];

export function resetAuthState() {
  setupComplete = false;
  sessions = [fakeSession()];
}

export function seedSessions(...seed: AccountSession[]) {
  sessions = seed;
}

export const authHandlers = [
  http.get("/api/setup/status", () => {
    return HttpResponse.json({ setup_complete: setupComplete });
  }),

  http.post("/api/setup/init", async ({ request }) => {
    const body = (await request.json()) as { username: string; password: string };
    setupComplete = true;
    return HttpResponse.json(fakeAuthResponse({ username: body.username }));
  }),

  http.post("/api/auth/login", async ({ request }) => {
    const body = (await request.json()) as { username: string; password: string };
    if (body.username === "fail" || body.password === "wrong") {
      return HttpResponse.json(
        { code: "AUTH_INVALID_CREDENTIALS", error: "Invalid credentials", category: "auth" },
        { status: 401 },
      );
    }
    return HttpResponse.json(fakeAuthResponse());
  }),

  http.get("/api/auth/me", () => {
    return HttpResponse.json(fakeCurrentUser());
  }),

  http.post("/api/auth/refresh", () => {
    return HttpResponse.json(fakeAuthResponse());
  }),

  http.put("/api/account", async ({ request }) => {
    const body = (await request.json()) as { display_name?: string };
    return HttpResponse.json(fakeCurrentUser(body));
  }),

  http.put("/api/account/password", async ({ request }) => {
    const body = (await request.json()) as { current_password: string };
    if (body.current_password === "wrong") {
      return HttpResponse.json(
        { code: "PASSWORD_WRONG", error: "Wrong password", category: "validation" },
        { status: 400 },
      );
    }
    return HttpResponse.json(fakeAuthResponse());
  }),

  http.get("/api/account/sessions", () => HttpResponse.json(sessions)),

  http.delete("/api/account/sessions/:id", ({ params }) => {
    if (!sessions.some((session) => session.id === params.id)) {
      return HttpResponse.json(
        { code: "NOT_FOUND", error: "Session not found", category: "not_found" },
        { status: 404 },
      );
    }
    sessions = sessions.filter((session) => session.id !== params.id);
    return new HttpResponse(null, { status: 204 });
  }),

  http.post("/api/account/sign-out-everywhere", () => new HttpResponse(null, { status: 204 })),
];
