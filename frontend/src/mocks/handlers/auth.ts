import { HttpResponse, http } from "msw";
import { fakeAuthResponse, fakeCurrentUser } from "@/mocks/accounts";

let setupComplete = false;

export function resetAuthState() {
  setupComplete = false;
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

  http.post("/api/account/sign-out-everywhere", () => new HttpResponse(null, { status: 204 })),
];
