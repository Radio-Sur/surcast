import { configure, fireEvent } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { Route, Routes } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { server } from "@/mocks/server";
import { AdminIcecastPage } from "@/pages/admin/icecast";
import { render, screen, setupAuth, userEvent, waitFor } from "@/test/test-utils";

configure({ asyncUtilTimeout: 5000 });

beforeEach(() => {
  server.resetHandlers();
  setupAuth();
});

const defaultSettings = {
  settings: {
    enabled: false,
    mode: "managed",
    port: 8000,
    source_password: "hackme",
    admin_user: "admin",
    admin_password: "admin",
    external_url: null,
    external_source_pw: null,
    external_admin_pw: null,
    external_accept_any_certificate: false,
    max_listeners: 1000,
  },
  running: false,
};

describe("Admin Icecast Page", () => {
  it("shows a disabled, password-free Icecast preview for demo users", async () => {
    const mutation = vi.fn();
    server.use(
      http.get("/api/auth/me", () =>
        HttpResponse.json({ id: "demo", username: "demo", role: "demo", created_at: "2026-01-01T00:00:00Z" }),
      ),
      http.get("/api/admin/icecast", () => HttpResponse.json(defaultSettings)),
      http.patch("/api/admin/icecast", () => {
        mutation();
        return HttpResponse.json({});
      }),
      http.post("/api/admin/icecast/start", () => {
        mutation();
        return HttpResponse.json({});
      }),
    );
    render(<AdminIcecastPage />, { route: "/admin/icecast" });
    await screen.findByText(/Icecast settings preview/i);
    expect(screen.getByRole("combobox")).toHaveAttribute("aria-disabled", "true");
    expect(screen.getByLabelText("Port")).toBeDisabled();
    const sourcePassword = screen.getByLabelText("Source password");
    expect(sourcePassword).toBeDisabled();
    expect(sourcePassword).toHaveValue("");
    expect(screen.getByLabelText("Admin password")).toBeDisabled();
    const save = screen.getByRole("button", { name: /^save$/i });
    const start = screen.getByRole("button", { name: /^start$/i });
    expect(save).toBeDisabled();
    expect(start).toBeDisabled();
    fireEvent.click(save);
    fireEvent.click(start);
    expect(mutation).not.toHaveBeenCalled();
  });

  it("renders icecast settings form and shows stopped status", async () => {
    server.use(http.get("/api/admin/icecast", () => HttpResponse.json(defaultSettings)));
    render(<AdminIcecastPage />, { route: "/admin/icecast" });
    await waitFor(() => expect(screen.getByText(/stopped/i)).toBeInTheDocument(), { timeout: 5000 });
    expect(screen.getByRole("button", { name: /start/i })).toBeInTheDocument();
  });

  it("shows running status when icecast is running", async () => {
    server.use(http.get("/api/admin/icecast", () => HttpResponse.json({ ...defaultSettings, running: true })));
    render(<AdminIcecastPage />, { route: "/admin/icecast" });
    await waitFor(() => expect(screen.getByText(/running/i)).toBeInTheDocument(), { timeout: 5000 });
    expect(screen.getByRole("button", { name: /stop/i })).toBeInTheDocument();
  });

  it("switches to external mode", async () => {
    server.use(http.get("/api/admin/icecast", () => HttpResponse.json(defaultSettings)));
    render(<AdminIcecastPage />, { route: "/admin/icecast" });
    await waitFor(() => expect(screen.getByText(/stopped/i)).toBeInTheDocument(), { timeout: 5000 });
    const user = userEvent.setup();
    await user.click(screen.getByText(/managed/i));
    await user.click(screen.getByText(/external/i));
    expect(screen.getByText(/test connection/i)).toBeInTheDocument();
  });

  it("shows save button", async () => {
    server.use(http.get("/api/admin/icecast", () => HttpResponse.json(defaultSettings)));
    render(<AdminIcecastPage />, { route: "/admin/icecast" });
    await waitFor(() => expect(screen.getByText(/stopped/i)).toBeInTheDocument(), { timeout: 5000 });
    expect(screen.getByRole("button", { name: /save/i })).toBeInTheDocument();
  });

  it("saves the listener limit as a number and refuses values the server would not accept", async () => {
    let saved: Record<string, unknown> | undefined;
    const settings = { ...defaultSettings.settings, max_listeners: 500 };
    server.use(
      http.get("/api/admin/icecast", () => HttpResponse.json({ ...defaultSettings, settings })),
      http.patch("/api/admin/icecast", async ({ request }) => {
        saved = (await request.json()) as Record<string, unknown>;
        return HttpResponse.json({});
      }),
    );
    render(<AdminIcecastPage />, { route: "/admin/icecast" });
    const user = userEvent.setup();
    const limit = await screen.findByRole("spinbutton", { name: "Listener limit" });
    await waitFor(() => expect(limit).toHaveValue(500));
    const save = screen.getByRole("button", { name: "Save" });

    await user.clear(limit);
    expect(save).toBeDisabled();
    await user.type(limit, "100001");
    expect(save).toBeDisabled();
    await user.clear(limit);
    await user.type(limit, "250");
    await user.click(save);
    await waitFor(() => expect(saved).toMatchObject({ max_listeners: 250 }));
  });

  it("connects to a server with an unknown certificate only when told to", async () => {
    let settings = { ...defaultSettings.settings, mode: "external", external_url: "https://icecast.example:8443" };
    server.use(
      http.get("/api/admin/icecast", () => HttpResponse.json({ ...defaultSettings, settings })),
      http.patch("/api/admin/icecast", async ({ request }) => {
        settings = { ...settings, ...((await request.json()) as Partial<typeof settings>) };
        return HttpResponse.json({});
      }),
      http.post("/api/admin/icecast/test", () =>
        HttpResponse.json({ code: "ICECAST_CERTIFICATE_UNTRUSTED", category: "icecast" }, { status: 500 }),
      ),
    );
    render(<AdminIcecastPage />, { route: "/admin/icecast" });
    const user = userEvent.setup();
    const accept = await screen.findByRole("switch", { name: "Accept any certificate" });
    expect(accept).not.toBeChecked();
    await user.click(screen.getByRole("button", { name: "Test Connection" }));
    expect(
      (await screen.findAllByText(/certificate of the external Icecast server is not trusted/)).length,
    ).toBeGreaterThan(0);

    await user.click(accept);
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(settings.external_accept_any_certificate).toBe(true));
    expect(accept).toBeChecked();
  });

  it("is available to accounts with system.settings only", async () => {
    const requested = vi.fn();
    const account = (global: string[]) =>
      http.get("/api/auth/me", () =>
        HttpResponse.json({
          id: "u",
          username: "ola",
          role: "user",
          permissions: { all: false, global, every_station: [], stations: {}, every_playlist: [], playlists: {} },
        }),
      );
    server.use(
      account(["library.view"]),
      http.get("/api/admin/icecast", () => {
        requested();
        return HttpResponse.json(defaultSettings);
      }),
    );
    const page = (
      <Routes>
        <Route path="/" element={<p>Home</p>} />
        <Route path="/admin/icecast" element={<AdminIcecastPage />} />
      </Routes>
    );
    const { unmount } = render(page, { route: "/admin/icecast" });
    expect(await screen.findByText("Home")).toBeInTheDocument();
    expect(requested).not.toHaveBeenCalled();
    unmount();

    server.use(account(["system.settings"]));
    render(page, { route: "/admin/icecast" });
    expect(await screen.findByRole("button", { name: "Save" })).toBeEnabled();
  });
});
