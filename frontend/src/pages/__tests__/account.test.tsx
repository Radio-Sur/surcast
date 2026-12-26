import { fireEvent } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { Route, Routes } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppLayout } from "@/components/layout/app-layout";
import { fakeAuthResponse } from "@/mocks/accounts";
import { server } from "@/mocks/server";
import { AccountPage } from "@/pages/account";
import { render, screen, setupAuth, userEvent, waitFor } from "@/test/test-utils";

function openAccount() {
  render(
    <Routes>
      <Route path="/login" element={<div>Login page</div>} />
      <Route element={<AppLayout />}>
        <Route path="/account" element={<AccountPage />} />
      </Route>
    </Routes>,
    { route: "/account" },
  );
  return userEvent.setup({ delay: null, pointerEventsCheck: 0 });
}

function fill(label: RegExp, value: string) {
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
}

async function fillPasswords(current: string, next: string, repeat: string) {
  await screen.findByLabelText(/^current password/i, undefined, { timeout: 5000 });
  fill(/^current password/i, current);
  fill(/^new password/i, next);
  fill(/^repeat the new password/i, repeat);
}

beforeEach(() => setupAuth({ role: "user", username: "ania" }));

describe("Account page", () => {
  it("stays signed in with the tokens returned by a password change", async () => {
    const sent = vi.fn();
    const usedToken = vi.fn();
    server.use(
      http.put("/api/account/password", async ({ request }) => {
        sent(await request.json());
        return HttpResponse.json({
          ...fakeAuthResponse({ role: "user", username: "ania" }),
          access_token: "new-access",
          refresh_token: "new-refresh",
        });
      }),
      http.put("/api/account", ({ request }) => {
        usedToken(request.headers.get("Authorization"));
        return HttpResponse.json(fakeAuthResponse({ role: "user", username: "ania", display_name: "Ania" }).user);
      }),
    );
    const user = openAccount();
    await fillPasswords("old-password", "new-password", "new-password");
    await user.click(screen.getByRole("button", { name: "Change password" }));
    expect(await screen.findByText("Password changed")).toBeInTheDocument();
    expect(sent).toHaveBeenCalledWith({ current_password: "old-password", new_password: "new-password" });
    expect(localStorage.getItem("access_token")).toBe("new-access");
    expect(localStorage.getItem("refresh_token")).toBe("new-refresh");
    expect(screen.getByLabelText(/^current password/i)).toHaveValue("");

    fill(/^display name/i, "Ania");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(usedToken).toHaveBeenCalledWith("Bearer new-access"));
    expect(await screen.findByRole("button", { name: "Ania" })).toBeInTheDocument();
  });

  it("shows a wrong current password at its field and keeps the session", async () => {
    const user = openAccount();
    await fillPasswords("wrong", "new-password", "new-password");
    await user.click(screen.getByRole("button", { name: "Change password" }));
    expect(await screen.findByText("The current password is wrong.")).toBeVisible();
    expect(screen.getByLabelText(/^current password/i)).toBeInvalid();
    expect(localStorage.getItem("access_token")).toBe("mock-token");
  });

  it("does not send passwords that differ", async () => {
    openAccount();
    await fillPasswords("old-password", "new-password", "new-passwort");
    expect(screen.getByText("The passwords are different")).toBeVisible();
    expect(screen.getByRole("button", { name: "Change password" })).toBeDisabled();
  });

  it("signs out everywhere only after confirmation", async () => {
    const signedOut = vi.fn();
    server.use(
      http.post("/api/account/sign-out-everywhere", () => {
        signedOut();
        return new HttpResponse(null, { status: 204 });
      }),
    );
    const user = openAccount();
    await user.click(await screen.findByRole("button", { name: "Sign out everywhere" }, { timeout: 5000 }));
    expect(signedOut).not.toHaveBeenCalled();
    await user.click((await screen.findAllByRole("button", { name: "Sign out everywhere" })).at(-1)!);
    expect(await screen.findByText("Login page")).toBeInTheDocument();
    expect(signedOut).toHaveBeenCalledOnce();
    expect(localStorage.getItem("access_token")).toBeNull();
  });
});
