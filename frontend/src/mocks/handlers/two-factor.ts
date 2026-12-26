import { type HttpHandler, HttpResponse, http } from "msw";
import { fakeAuthResponse, fakeCurrentUser } from "@/mocks/accounts";

/** The only code the mock server accepts from the authenticator app. */
export const APP_CODE = "123456";
export const APP_SECRET = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

const PASSWORD_WRONG = { code: "PASSWORD_WRONG", error: "Wrong password", category: "validation" };
const CODE_WRONG = { code: "TWO_FACTOR_INVALID", error: "Wrong code" };

let enabled = false;
let recoveryCodes: string[] = [];
let generation = 0;

function newRecoveryCodes() {
  generation++;
  recoveryCodes = Array.from({ length: 10 }, (_, number) => `gen${generation}-code-0000-000${number}`);
  return recoveryCodes;
}

export function resetTwoFactorState() {
  enabled = false;
  recoveryCodes = [];
  generation = 0;
}

/** Turns it on, with this many recovery codes left. */
export function seedTwoFactor(codesLeft = 10) {
  enabled = true;
  recoveryCodes = newRecoveryCodes().slice(0, codesLeft);
}

function takeCode(code: string) {
  if (code === APP_CODE) return true;
  if (!recoveryCodes.includes(code)) return false;
  recoveryCodes = recoveryCodes.filter((other) => other !== code);
  return true;
}

export const twoFactorHandlers: HttpHandler[] = [
  http.post("/api/auth/login/two-factor", async ({ request }) => {
    const { code } = (await request.json()) as { code: string };
    if (!takeCode(code)) return HttpResponse.json({ ...CODE_WRONG, category: "auth" }, { status: 401 });
    return HttpResponse.json(fakeAuthResponse({ two_factor_enabled: true }));
  }),

  http.get("/api/account/two-factor", () =>
    HttpResponse.json({ enabled, recovery_codes_left: enabled ? recoveryCodes.length : 0 }),
  ),

  http.post("/api/account/two-factor/setup", async ({ request }) => {
    const { password } = (await request.json()) as { password: string };
    if (password === "wrong") return HttpResponse.json(PASSWORD_WRONG, { status: 400 });
    return HttpResponse.json({
      secret: APP_SECRET,
      uri: `otpauth://totp/Surcast:${fakeCurrentUser().username}?secret=${APP_SECRET}&issuer=Surcast`,
    });
  }),

  http.post("/api/account/two-factor/enable", async ({ request }) => {
    const { code } = (await request.json()) as { code: string };
    if (code !== APP_CODE) return HttpResponse.json({ ...CODE_WRONG, category: "validation" }, { status: 400 });
    enabled = true;
    return HttpResponse.json({
      ...fakeAuthResponse({ two_factor_enabled: true }),
      access_token: "two-factor-access",
      refresh_token: "two-factor-refresh",
      recovery_codes: newRecoveryCodes(),
    });
  }),

  http.post("/api/account/two-factor/disable", async ({ request }) => {
    const { password, code } = (await request.json()) as { password: string; code: string };
    if (password === "wrong") return HttpResponse.json(PASSWORD_WRONG, { status: 400 });
    if (!takeCode(code)) return HttpResponse.json({ ...CODE_WRONG, category: "validation" }, { status: 400 });
    enabled = false;
    return new HttpResponse(null, { status: 204 });
  }),

  http.post("/api/account/two-factor/recovery-codes", async ({ request }) => {
    const { code } = (await request.json()) as { code: string };
    if (!takeCode(code)) return HttpResponse.json({ ...CODE_WRONG, category: "validation" }, { status: 400 });
    return HttpResponse.json({ recovery_codes: newRecoveryCodes() });
  }),
];
