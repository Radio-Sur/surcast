import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it, vi } from "vitest";
import App from "@/App";
import { fakeBroadcast, fakeLiveStatus } from "@/mocks/data";
import { server } from "@/mocks/server";
import { DjPage } from "@/pages/dj";
import { render, rtlRender, screen, userEvent, waitFor, within } from "@/test/test-utils";
import type { DjStatus } from "@/types/dj";
import type { Broadcast } from "@/types/live";

/** Far from the clock of the browser, which must not matter. */
const NOW = "2026-03-01T20:00:00Z";

function fakeDjStatus(overrides?: Partial<DjStatus>): DjStatus {
  return {
    now: NOW,
    id: "d1",
    name: "DJ Nova",
    station: { id: "s1", name: "My Radio", is_started: true },
    live_enabled: true,
    connection: {
      host: "radio.example.com",
      port: 8005,
      mount: "/my-radio",
      username: "nova",
      formats: ["mp3", "aac", "vorbis", "opus", "flac"],
    },
    enforce_schedule: true,
    current_slot: { ends_at: "2026-03-01T20:10:30Z" },
    next_slot: null,
    on_air: null,
    jingles_enabled: true,
    ...overrides,
  };
}

const ended = () => HttpResponse.json({ code: "AUTH_EXPIRED", error: "expired" }, { status: 401 });

/** Answers like the server, which knows only the token `dj-token`. */
function serve(status: Partial<DjStatus> = {}, broadcasts: Broadcast[] = []) {
  const allowed = (request: Request) => request.headers.get("Authorization") === "Bearer dj-token";
  server.use(
    http.get("/api/dj/me", ({ request }) => (allowed(request) ? HttpResponse.json(fakeDjStatus(status)) : ended())),
    http.get("/api/dj/recordings", ({ request }) =>
      allowed(request) ? HttpResponse.json({ broadcasts, total: broadcasts.length, page: 1, per_page: 10 }) : ended(),
    ),
  );
}

function openSignedIn() {
  localStorage.setItem("surcast-dj-token", "dj-token");
  render(<DjPage />, { route: "/dj" });
  return userEvent.setup({ delay: null });
}

beforeEach(() => {
  localStorage.clear();
});

describe("Signing in", () => {
  it("takes the station from the link and leaves the session of the panel alone", async () => {
    const sent = vi.fn();
    const signedOut = vi.fn();
    serve();
    server.use(
      http.post("/api/dj/login", async ({ request }) => {
        sent(await request.json());
        return HttpResponse.json({ token: "dj-token", expires_at: "2026-03-02T08:00:00Z" });
      }),
      http.post("/api/dj/logout", ({ request }) => {
        signedOut(request.headers.get("Authorization"));
        return new HttpResponse(null, { status: 204 });
      }),
    );
    localStorage.setItem("access_token", "panel-token");
    render(<DjPage />, { route: "/dj?station=my-radio" });
    const user = userEvent.setup({ delay: null });
    expect(screen.getByLabelText(/^station/i)).toHaveValue("my-radio");
    await user.type(screen.getByLabelText(/^username/i), "nova");
    await user.type(screen.getByLabelText(/^password/i), "secret-pass{Enter}");

    expect(await screen.findByRole("heading", { name: "DJ Nova" })).toBeInTheDocument();
    expect(sent.mock.calls).toEqual([[{ station: "my-radio", username: "nova", password: "secret-pass" }]]);
    expect(localStorage.getItem("surcast-dj-token")).toBe("dj-token");

    await user.click(screen.getByRole("button", { name: "Log out" }));
    expect(await screen.findByLabelText(/^station/i)).toHaveValue("my-radio");
    expect(localStorage.getItem("surcast-dj-token")).toBeNull();
    expect(localStorage.getItem("access_token")).toBe("panel-token");
    await waitFor(() => expect(signedOut.mock.calls).toEqual([["Bearer dj-token"]]));
  });

  it("signs out even when the server cannot be reached", async () => {
    serve();
    const asked = vi.fn();
    server.use(
      http.post("/api/dj/logout", () => {
        asked();
        return HttpResponse.error();
      }),
    );
    const user = openSignedIn();
    await screen.findByRole("heading", { name: "DJ Nova" });
    await user.click(screen.getByRole("button", { name: "Log out" }));
    expect(await screen.findByLabelText(/^password/i)).toBeInTheDocument();
    expect(localStorage.getItem("surcast-dj-token")).toBeNull();
    await waitFor(() => expect(asked).toHaveBeenCalledOnce());
  });

  it("explains a refusal", async () => {
    server.use(
      http.post("/api/dj/login", () =>
        HttpResponse.json({ code: "DJ_CREDENTIALS_INVALID", error: "wrong" }, { status: 401 }),
      ),
    );
    render(<DjPage />, { route: "/dj" });
    const user = userEvent.setup({ delay: null });
    await user.type(screen.getByLabelText(/^station/i), "nowhere");
    await user.type(screen.getByLabelText(/^username/i), "nova");
    await user.type(screen.getByLabelText(/^password/i), "wrong{Enter}");
    expect(await screen.findByText("The station, the username or the password is wrong.")).toBeInTheDocument();
    expect(screen.getByLabelText(/^username/i)).toHaveValue("nova");
  });

  it("asks again when the server has ended the session", async () => {
    serve();
    localStorage.setItem("surcast-dj-token", "old-token");
    render(<DjPage />, { route: "/dj" });
    expect(await screen.findByText("Your session has ended. Sign in again.")).toBeInTheDocument();
    expect(screen.getByLabelText(/^password/i)).toBeInTheDocument();
    expect(localStorage.getItem("surcast-dj-token")).toBeNull();
  });

  it("opens without the panel around it", async () => {
    const setup = vi.fn();
    server.use(
      http.get("/api/setup/status", () => {
        setup();
        return HttpResponse.json({ setup_complete: true });
      }),
    );
    window.history.pushState({}, "", "/dj?station=my-radio");
    rtlRender(<App />);
    expect(await screen.findByLabelText(/^station/i)).toHaveValue("my-radio");
    expect(setup).not.toHaveBeenCalled();
  });
});

describe("The slot", () => {
  it("counts down by the clock of the server", async () => {
    serve();
    openSignedIn();
    const timer = await screen.findByRole("timer", { name: "Time left" });
    expect(timer).toHaveTextContent(/^10:(30|29|28)$/);
    const before = timer.textContent;
    await waitFor(() => expect(timer.textContent).not.toBe(before), { timeout: 3000 });
    expect(timer).toHaveTextContent(/^10:2\d$/);
    expect(screen.getByText("The server disconnects you at the end of the slot.")).toBeInTheDocument();
    expect(screen.queryByText(/about to end/)).not.toBeInTheDocument();
  });

  it("warns five minutes before the server disconnects the DJ", async () => {
    serve({ current_slot: { ends_at: "2026-03-01T20:05:00Z" } });
    openSignedIn();
    const warning = "Your slot is about to end, and the server will disconnect you.";
    expect(await screen.findByText(warning)).toBeInTheDocument();
  });

  it("does not threaten with a disconnect that will not happen", async () => {
    serve({ enforce_schedule: false, current_slot: { ends_at: "2026-03-01T20:04:00Z" } });
    openSignedIn();
    expect(await screen.findByText("Your slot is about to end.")).toBeInTheDocument();
    expect(screen.getByText("You will not be disconnected at the end of the slot.")).toBeInTheDocument();
    expect(screen.queryByText(/server (will disconnect|disconnects) you/)).not.toBeInTheDocument();
  });

  it("says when the DJ may connect next", async () => {
    const next_slot = { starts_at: "2026-03-02T22:00:00Z", ends_at: "2026-03-03T01:00:00Z" };
    serve({ current_slot: null, next_slot });
    openSignedIn();
    expect(await screen.findByText(/^You cannot connect now\. You can connect from: .*2026/)).toBeInTheDocument();
    expect(screen.getByText(/^Next slot: /)).toBeInTheDocument();
    expect(screen.queryByRole("timer")).not.toBeInTheDocument();
  });

  it("tells who is on air and how to connect", async () => {
    serve({ on_air: fakeLiveStatus({ streamer_id: "d2", streamer_name: "Echo" }) });
    openSignedIn();
    expect(await screen.findByText("Echo is on air")).toBeInTheDocument();
    for (const [name, value] of [
      ["Host", "radio.example.com"],
      ["Port", "8005"],
      ["Mount point", "/my-radio"],
      ["Username", "nova"],
    ]) {
      expect(within(screen.getByRole("group", { name })).getByText(value)).toBeInTheDocument();
    }
  });
});

describe("Recordings", () => {
  it("can be played and downloaded, but not deleted", async () => {
    const recording = {
      format: "mp3" as const,
      bytes: 1024,
      error: null,
      interrupted: false,
      available: false,
      duration_ms: null,
    };
    serve({}, [
      fakeBroadcast({ id: "b2", started_at: "2026-03-01T19:00:00Z", ended_at: null, recording }),
      fakeBroadcast({ id: "b1" }),
    ]);
    const user = openSignedIn();
    expect(await screen.findByText("In progress")).toBeInTheDocument();
    expect(screen.getByText("1:30:00 · MP3 · 5.0 MB")).toBeInTheDocument();
    // Only the finished one.
    expect(screen.getByRole("link", { name: "Download" })).toHaveAttribute(
      "href",
      "/api/dj/recordings/b1/file?token=dj-token&download=1",
    );
    await user.click(screen.getByRole("button", { name: "Play the recording" }));
    expect(document.querySelector("audio")).toHaveAttribute("src", "/api/dj/recordings/b1/file?token=dj-token");
    expect(screen.queryByRole("button", { name: /delete/i })).not.toBeInTheDocument();
  });
});

describe("Jingles", () => {
  const onAir = fakeLiveStatus({ streamer_id: "d1", streamer_name: "DJ Nova" });

  it("can be played and stopped by the DJ on air", async () => {
    const played = vi.fn();
    const stopped = vi.fn();
    serve({ on_air: onAir });
    server.use(
      http.get("/api/dj/jingles", () =>
        HttpResponse.json([{ id: "set1", name: "Idents", jingles: [{ id: "j1", name: "Hello", duration_ms: 3000 }] }]),
      ),
      http.post("/api/dj/jingles/play", async ({ request }) => {
        played(await request.json());
        return new HttpResponse(null, { status: 204 });
      }),
      http.post("/api/dj/jingles/stop", () => {
        stopped();
        return new HttpResponse(null, { status: 204 });
      }),
    );
    const user = openSignedIn();
    expect(await screen.findByText("You are on air")).toBeInTheDocument();
    await user.click(await screen.findByRole("button", { name: /^Hello/ }));
    await waitFor(() => expect(played.mock.calls).toEqual([[{ jingle_id: "j1" }]]));
    await user.click(screen.getByRole("button", { name: /stop/i }));
    await waitFor(() => expect(stopped).toHaveBeenCalledOnce());
  });

  it("are not offered off air", async () => {
    serve();
    openSignedIn();
    expect(await screen.findByText("The buttons appear here while you are on air.")).toBeInTheDocument();
  });

  it("are left out when the station does not allow them", async () => {
    serve({ on_air: onAir, jingles_enabled: false });
    openSignedIn();
    expect(await screen.findByText("You are on air")).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Jingles" })).not.toBeInTheDocument();
  });
});
