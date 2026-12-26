import { HttpResponse, http } from "msw";
import { Route, Routes } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { APP_CODE } from "@/mocks/handlers/two-factor";
import { server } from "@/mocks/server";
import { LoginPage } from "@/pages/login";
import { render, screen, userEvent, waitFor } from "@/test/test-utils";

function openLogin() {
  render(
    <Routes>
      <Route path="/login" element={<LoginPage />} />
      <Route path="/" element={<div>Home page</div>} />
    </Routes>,
    { route: "/login" },
  );
  return userEvent.setup({ delay: null });
}

async function enterPassword(user: ReturnType<typeof userEvent.setup>) {
  await user.type(await screen.findByLabelText(/^username/i, undefined, { timeout: 5000 }), "ania");
  await user.type(screen.getByLabelText(/^password/i), "password");
  await user.click(screen.getByRole("button", { name: "Sign in" }));
}

function withTwoFactor() {
  server.use(
    http.post("/api/auth/login", () => HttpResponse.json({ two_factor_required: true, challenge: "the-challenge" })),
  );
}

/** Records the second step and passes it on to the mock server. */
function recordCodes() {
  const sent = vi.fn();
  server.use(
    http.post("/api/auth/login/two-factor", async ({ request }) => {
      sent(await request.clone().json());
    }),
  );
  return sent;
}

beforeEach(() => {
  localStorage.clear();
  server.use(http.get("/api/setup/status", () => HttpResponse.json({ setup_complete: true })));
});

describe("Login", () => {
  it("needs the password alone without two-factor sign-in", async () => {
    const user = openLogin();
    await enterPassword(user);
    expect(await screen.findByText("Home page")).toBeInTheDocument();
    expect(localStorage.getItem("access_token")).toBe("mock-access-token");
  });

  it("signs in as soon as the sixth digit is in", async () => {
    withTwoFactor();
    const sent = recordCodes();
    const user = openLogin();
    await enterPassword(user);
    const field = await screen.findByLabelText(/^code from the app/i);
    expect(field).toHaveFocus();
    expect(field).toHaveAttribute("inputmode", "numeric");
    expect(field).toHaveAttribute("autocomplete", "one-time-code");
    expect(localStorage.getItem("access_token")).toBeNull();
    await user.type(field, APP_CODE.slice(0, 5));
    expect(sent).not.toHaveBeenCalled();
    await user.type(field, APP_CODE.slice(5));
    expect(await screen.findByText("Home page")).toBeInTheDocument();
    expect(sent.mock.calls).toEqual([[{ challenge: "the-challenge", code: APP_CODE }]]);
    expect(localStorage.getItem("access_token")).toBe("mock-access-token");
  });

  it("explains a wrong code once and takes a pasted one next", async () => {
    withTwoFactor();
    const sent = recordCodes();
    const user = openLogin();
    // A leftover session must not make the client renew it and send the code twice.
    localStorage.setItem("refresh_token", "old-refresh");
    await enterPassword(user);
    const field = await screen.findByLabelText(/^code from the app/i);
    await user.type(field, "000000");
    expect(await screen.findByText(/the code is wrong, has expired or was already used/i)).toBeVisible();
    expect(sent).toHaveBeenCalledOnce();
    expect(field).toHaveValue("");
    expect(field).toHaveFocus();
    await user.paste("123 456");
    expect(await screen.findByText("Home page")).toBeInTheDocument();
  });

  it("goes back to the password when the challenge has expired", async () => {
    withTwoFactor();
    server.use(
      http.post("/api/auth/login/two-factor", () =>
        HttpResponse.json({ code: "TWO_FACTOR_EXPIRED", error: "expired", category: "auth" }, { status: 401 }),
      ),
    );
    const user = openLogin();
    await enterPassword(user);
    await user.type(await screen.findByLabelText(/^code from the app/i), APP_CODE);
    expect(await screen.findByText("The sign-in took too long. Enter your password again.")).toBeVisible();
    expect(screen.getByLabelText(/^username/i)).toHaveValue("ania");
    expect(screen.getByLabelText(/^password/i)).toHaveValue("");
    expect(screen.getByLabelText(/^password/i)).toHaveFocus();
  });

  it("accepts a recovery code instead", async () => {
    withTwoFactor();
    const sent = vi.fn();
    server.use(
      http.post("/api/auth/login/two-factor", async ({ request }) => {
        sent(await request.json());
        return HttpResponse.json({ code: "TWO_FACTOR_THROTTLED", error: "slow down" }, { status: 429 });
      }),
    );
    const user = openLogin();
    await enterPassword(user);
    await user.type(await screen.findByLabelText(/^code from the app/i), "12");
    await user.click(screen.getByRole("button", { name: "Use a recovery code" }));
    const field = screen.getByLabelText(/^recovery code/i);
    expect(field).toHaveFocus();
    expect(field).toHaveValue("");
    await user.type(field, "k7qm-2xvp-9rht-c4da{Enter}");
    await waitFor(() =>
      expect(sent.mock.calls).toEqual([[{ challenge: "the-challenge", code: "k7qm-2xvp-9rht-c4da" }]]),
    );
    expect(await screen.findByText(/too many wrong codes were entered for this account/i)).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Back to the password" }));
    expect(screen.getByLabelText(/^password/i)).toBeVisible();
    expect(screen.queryByText(/too many wrong codes/i)).not.toBeInTheDocument();
  });
});
