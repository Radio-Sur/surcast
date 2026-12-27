import { act } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { Route, Routes } from "react-router-dom";
import { beforeEach, describe, expect, it } from "vitest";
import { AppLayout } from "@/components/layout/app-layout";
import { fakeCurrentUser } from "@/mocks/accounts";
import { server } from "@/mocks/server";
import { render, screen, setupAuth, userEvent, waitFor } from "@/test/test-utils";

function openForm() {
  render(
    <Routes>
      <Route element={<AppLayout />}>
        <Route path="/" element={<input aria-label="Title" />} />
      </Route>
      <Route path="/login" element={<div>Login Page</div>} />
    </Routes>,
    { route: "/" },
  );
  return userEvent.setup({ delay: null });
}

beforeEach(() => {
  server.resetHandlers();
  setupAuth();
});

describe("AppLayout", () => {
  it("shows loading spinner while auth is loading", async () => {
    server.use(http.get("/api/auth/me", () => new Promise(() => {})));
    render(<AppLayout />, { route: "/" });
    expect(screen.getByRole("progressbar")).toBeInTheDocument();
  });

  it("renders sidebar and header when authenticated", async () => {
    server.use(
      http.get("/api/auth/me", () =>
        HttpResponse.json({
          id: "1",
          username: "admin",
          role: "admin",
          created_at: "2026-01-01T00:00:00Z",
        }),
      ),
    );
    render(
      <Routes>
        <Route element={<AppLayout />}>
          <Route path="/" element={<div>Dashboard Content</div>} />
        </Route>
      </Routes>,
      { route: "/" },
    );
    await waitFor(() => expect(screen.getByText("Dashboard")).toBeInTheDocument(), { timeout: 5000 });
    expect(screen.getByText("Dashboard Content")).toBeInTheDocument();
  });

  it("renders sidebar when authenticated and meQuery succeeds", async () => {
    server.use(
      http.get("/api/auth/me", () =>
        HttpResponse.json({
          id: "1",
          username: "admin",
          role: "admin",
          created_at: "2026-01-01T00:00:00Z",
        }),
      ),
    );
    render(
      <Routes>
        <Route element={<AppLayout />}>
          <Route path="/" element={<div>Dashboard Content</div>} />
        </Route>
        <Route path="/login" element={<div>Login Page</div>} />
      </Routes>,
      { route: "/" },
    );
    await waitFor(() => expect(screen.getByText("Dashboard")).toBeInTheDocument(), { timeout: 5000 });
    expect(screen.getByText("Dashboard Content")).toBeInTheDocument();
  });

  it("redirects to login when unauthenticated", async () => {
    localStorage.removeItem("access_token");
    server.use(http.get("/api/auth/me", () => HttpResponse.json(null, { status: 401 })));
    render(
      <Routes>
        <Route path="/" element={<AppLayout />} />
        <Route path="/login" element={<div>Login Page</div>} />
      </Routes>,
      { route: "/" },
    );
    await waitFor(() => expect(screen.getByText("Login Page")).toBeInTheDocument());
  });

  it("keeps a half-filled form when another tab renews the token", async () => {
    const token = (iat: number) => `header.${btoa(JSON.stringify({ sub: "1", iat }))}.signature`;
    localStorage.setItem("access_token", token(1));
    const user = openForm();
    await user.type(await screen.findByLabelText("Title", undefined, { timeout: 5000 }), "half a ti");
    localStorage.setItem("access_token", token(2));
    await act(async () => {
      window.dispatchEvent(
        new StorageEvent("storage", { key: "access_token", oldValue: token(1), newValue: token(2) }),
      );
    });
    expect(screen.getByLabelText("Title")).toHaveValue("half a ti");
  });

  it("offers to try again when the account cannot be loaded and stays signed in", async () => {
    let available = false;
    server.use(
      http.get("/api/auth/me", () =>
        available ? HttpResponse.json(fakeCurrentUser()) : HttpResponse.json(null, { status: 503 }),
      ),
    );
    const user = openForm();
    const retry = await screen.findByRole("button", { name: "Retry" }, { timeout: 5000 });
    expect(localStorage.getItem("access_token")).toBe("mock-token");
    expect(localStorage.getItem("refresh_token")).toBe("mock-refresh");
    available = true;
    await user.click(retry);
    expect(await screen.findByLabelText("Title", undefined, { timeout: 5000 })).toBeInTheDocument();
  });

  it("signs out when the server rejects a renewed token as well", async () => {
    server.use(http.get("/api/auth/me", () => HttpResponse.json(null, { status: 401 })));
    openForm();
    expect(await screen.findByText("Login Page", undefined, { timeout: 5000 })).toBeInTheDocument();
    expect(localStorage.getItem("access_token")).toBeNull();
  });
});
