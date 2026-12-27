import { HttpResponse, http } from "msw";
import { Route, Routes } from "react-router-dom";
import { beforeEach, describe, expect, it } from "vitest";
import { server } from "@/mocks/server";
import { SetupPage } from "@/pages/setup";
import { render, screen, userEvent, waitFor } from "@/test/test-utils";

beforeEach(() => {
  localStorage.clear();
  server.resetHandlers();
});

describe("Setup Page", () => {
  it("shows setup form when setup is incomplete", async () => {
    server.use(http.get("/api/setup/status", () => HttpResponse.json({ setup_complete: false })));
    render(<SetupPage />, { route: "/setup" });
    await waitFor(() => expect(screen.getByText("Create the initial admin account")).toBeInTheDocument(), {
      timeout: 5000,
    });
    expect(screen.getByPlaceholderText("admin")).toBeInTheDocument();
  });

  it("creates the admin account and signs it in", async () => {
    render(
      <Routes>
        <Route path="/setup" element={<SetupPage />} />
        <Route path="/login" element={<div>Login page</div>} />
        <Route path="/" element={<div>Home page</div>} />
      </Routes>,
      { route: "/setup" },
    );
    await waitFor(() => expect(screen.getByText("Create the initial admin account")).toBeInTheDocument(), {
      timeout: 5000,
    });
    const user = userEvent.setup();
    await user.type(screen.getByPlaceholderText("admin"), "admin");
    await user.type(screen.getByPlaceholderText("••••••••"), "password123");
    await user.click(screen.getByRole("button", { name: /create admin account/i }));
    expect(await screen.findByText("Home page", undefined, { timeout: 5000 })).toBeInTheDocument();
    expect(localStorage.getItem("access_token")).toBe("mock-access-token");
    expect(localStorage.getItem("refresh_token")).toBe("mock-refresh-token");
  });
});
