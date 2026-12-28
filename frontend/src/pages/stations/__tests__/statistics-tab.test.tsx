import { configure, fireEvent } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useAuth } from "@/hooks/use-auth";
import { fakeHistoryEntry } from "@/mocks/handlers/stats";
import { server } from "@/mocks/server";
import { ListenersTab } from "@/pages/stations/listeners-tab";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";

configure({ asyncUtilTimeout: 5000 });

/** Query strings of the requests, oldest first. */
let historyRequests: URLSearchParams[];
let exportRequests: URLSearchParams[];

beforeEach(() => {
  setupAuth();
  historyRequests = [];
  exportRequests = [];
  server.use(
    http.get("/api/stations/s1/history", ({ request }) => {
      const query = new URL(request.url).searchParams;
      historyRequests.push(query);
      const page = Number(query.get("page"));
      return HttpResponse.json({
        entries: [fakeHistoryEntry({ id: page, title: `Song of page ${page}` })],
        total: 120,
        page,
        per_page: Number(query.get("per_page")),
      });
    }),
    http.get("/api/stations/s1/history/export", ({ request }) => {
      exportRequests.push(new URL(request.url).searchParams);
      expect(request.headers.get("Authorization")).toBe("Bearer mock-token");
      return HttpResponse.text("\ufefftitle\r\nTest Song\r\n");
    }),
  );
});

afterEach(() => vi.restoreAllMocks());

/** The layout shows pages only once the account is known. */
function SignedIn() {
  return useAuth().user ? <ListenersTab stationId="s2" /> : null;
}

async function openView(name: string) {
  render(<ListenersTab stationId="s1" />);
  const user = userEvent.setup();
  await user.click(await screen.findByRole("button", { name }));
  return user;
}

const lastQuery = () => Object.fromEntries(historyRequests[historyRequests.length - 1]);

describe("statistics tab: listeners", () => {
  it("reloads the report for the chosen range", async () => {
    server.use(
      http.get("/api/stations/s1/reports/listeners", ({ request }) => {
        const range = new URL(request.url).searchParams.get("range");
        return HttpResponse.json({
          unique: range === "30d" ? 900 : 40,
          sessions: 55,
          avg_seconds: 3900,
          peak: 24,
          players: [{ name: "", sessions: 5 }],
          mounts: [{ mount_id: null, path: "", sessions: 1 }],
        });
      }),
    );
    render(<ListenersTab stationId="s1" />);
    expect(await screen.findByText("40")).toBeInTheDocument();
    expect(screen.getByText("1 h 5 min")).toBeInTheDocument();
    expect(screen.getByText("Unknown player")).toBeInTheDocument();
    expect(screen.getByText("Deleted mounts")).toBeInTheDocument();
    expect(screen.getByText("1 session")).toBeInTheDocument();

    await userEvent.setup().click(screen.getByRole("button", { name: "30d" }));
    expect(await screen.findByText("900")).toBeInTheDocument();
  });

  it("keeps demo accounts away from views their API refuses", async () => {
    const report = vi.fn();
    server.use(
      http.get("/api/auth/me", () => HttpResponse.json({ id: "d", username: "demo", role: "demo" })),
      http.get("/api/stations/s2/reports/listeners", () => {
        report();
        return HttpResponse.json({ code: "DEMO_RESTRICTED" }, { status: 403 });
      }),
      http.get("/api/stations/s2/listeners/history", () => HttpResponse.json({ points: [] })),
    );
    render(<SignedIn />);
    expect(await screen.findByText("No listener data yet.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Played" })).not.toBeInTheDocument();
    expect(report).not.toHaveBeenCalled();
  });
});

describe("statistics tab: played", () => {
  it("shows what was on air and how the audience changed", async () => {
    server.use(
      http.get("/api/stations/s1/history", () =>
        HttpResponse.json({
          entries: [
            fakeHistoryEntry({
              id: 3,
              kind: "live",
              title: "",
              artist: "DJ Ola",
              ended_at: null,
              listeners_start: 7,
              listeners_end: null,
            }),
            fakeHistoryEntry({ id: 2, title: "Loser", listeners_start: 20, listeners_end: 18 }),
          ],
          total: 2,
          page: 1,
          per_page: 50,
        }),
      ),
    );
    await openView("Played");
    const live = (await screen.findByText("DJ Ola")).closest("tr") as HTMLElement;
    expect(within(live).getByText(/Live broadcast/)).toBeInTheDocument();
    expect(within(live).getByText("On air")).toBeInTheDocument();
    expect(within(live).getByText("7")).toBeInTheDocument();
    const song = screen.getByText("Loser").closest("tr") as HTMLElement;
    expect(within(song).getByText(/20 → 18/)).toHaveTextContent("20 → 18 -2");
  });

  it("asks the server for the next page and goes back to the first one when a filter changes", async () => {
    const user = await openView("Played");
    expect(await screen.findByText("Song of page 1")).toBeInTheDocument();
    expect(lastQuery()).toEqual({ page: "1", per_page: "50" });

    await user.click(screen.getByRole("button", { name: "Next page" }));
    expect(await screen.findByText("Song of page 2")).toBeInTheDocument();
    expect(lastQuery()).toEqual({ page: "2", per_page: "50" });

    await user.click(screen.getByRole("combobox", { name: /Type/ }));
    await user.click(await screen.findByRole("option", { name: "TTS" }));
    await waitFor(() => expect(lastQuery()).toEqual({ page: "1", per_page: "50", kind: "tts" }));

    fireEvent.change(screen.getByRole("textbox", { name: "Title, artist or album" }), { target: { value: "R&B +1" } });
    await waitFor(() => expect(lastQuery()).toEqual({ page: "1", per_page: "50", kind: "tts", q: "R&B +1" }));

    await user.click(screen.getByRole("combobox", { name: /Type/ }));
    await user.click(await screen.findByRole("option", { name: "Jingle" }));
    await waitFor(() => expect(lastQuery()).toMatchObject({ kind: "jingle", q: "R&B +1" }));
  }, 30_000);

  it("includes the whole last day of the date range", async () => {
    await openView("Played");
    await screen.findByText("Song of page 1");
    fireEvent.change(screen.getByLabelText("From"), { target: { value: "2026-03-28" } });
    fireEvent.change(screen.getByLabelText("To"), { target: { value: "2026-03-31" } });
    await waitFor(() =>
      expect(lastQuery()).toMatchObject({
        from: new Date(2026, 2, 28).toISOString(),
        to: new Date(2026, 3, 1).toISOString(),
      }),
    );
  });

  it("does not ask for a range that ends before it starts", async () => {
    await openView("Played");
    await screen.findByText("Song of page 1");
    fireEvent.change(screen.getByLabelText("From"), { target: { value: "2026-03-10" } });
    await waitFor(() => expect(lastQuery()).toHaveProperty("from"));
    const requests = historyRequests.length;
    fireEvent.change(screen.getByLabelText("To"), { target: { value: "2026-03-09" } });
    expect(await screen.findByText("Must not be earlier than the start date")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Export CSV" })).toBeDisabled();
    expect(historyRequests).toHaveLength(requests);
  });

  it("tells an empty history from filters without a match", async () => {
    server.use(
      http.get("/api/stations/s1/history", () => HttpResponse.json({ entries: [], total: 0, page: 1, per_page: 50 })),
    );
    const user = await openView("Played");
    expect(await screen.findByText("Nothing has been played yet.")).toBeInTheDocument();
    await user.type(screen.getByRole("textbox", { name: "Title, artist or album" }), "x");
    expect(await screen.findByText("Nothing matches these filters.")).toBeInTheDocument();
  });

  it("downloads the CSV of the chosen days as the signed-in account, byte for byte", async () => {
    let file: Blob | undefined;
    let fileName = "";
    vi.stubGlobal(
      "URL",
      Object.assign(URL, {
        createObjectURL: (blob: Blob) => {
          file = blob;
          return "blob:history";
        },
        revokeObjectURL: () => {},
      }),
    );
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (this: HTMLAnchorElement) {
      fileName = this.download;
    });
    const user = await openView("Played");
    await screen.findByText("Song of page 1");
    fireEvent.change(screen.getByLabelText("From"), { target: { value: "2026-03-28" } });
    await user.click(screen.getByRole("button", { name: "Export CSV" }));

    await waitFor(() => expect(fileName).toBe("play-history_2026-03-28.csv"));
    expect(Object.fromEntries(exportRequests[0])).toEqual({ from: new Date(2026, 2, 28).toISOString() });
    // Excel needs the byte order mark to read the file as UTF-8.
    expect(file?.size).toBe(new TextEncoder().encode("\ufefftitle\r\nTest Song\r\n").length);
  });

  it("reports a failed export and lets the user try again", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    server.use(http.get("/api/stations/s1/history/export", () => new HttpResponse(null, { status: 403 })));
    const user = await openView("Played");
    await user.click(screen.getByRole("button", { name: "Export CSV" }));
    expect(await screen.findByRole("alert")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Export CSV" })).toBeEnabled();
  });
});

describe("statistics tab: top", () => {
  it("lists songs and artists with signed changes", async () => {
    server.use(
      http.get("/api/stations/s1/reports/top", () =>
        HttpResponse.json({
          songs: [
            { song_id: "a", title: "Gainer", artist: "A", plays: 4, avg_listeners: 12.46, avg_change: 1.25 },
            { song_id: null, title: "Flat", artist: "B", plays: 1, avg_listeners: 3, avg_change: -0.04 },
          ],
          artists: [{ artist: "A", plays: 1 }],
        }),
      ),
    );
    await openView("Top");
    const gainer = (await screen.findByText("Gainer")).closest("tr") as HTMLElement;
    expect(within(gainer).getByText("12.5")).toBeInTheDocument();
    expect(within(gainer).getByText("+1.3")).toBeInTheDocument();
    const flat = screen.getByText("Flat").closest("tr") as HTMLElement;
    expect(within(flat).getByText("0")).toBeInTheDocument();
    expect(screen.getByText("1 play")).toBeInTheDocument();
    expect(screen.getByText(/the sum can be higher than the number of plays/)).toBeInTheDocument();
  });
});

describe("statistics tab on a phone", () => {
  it("shows the same facts without tables", async () => {
    const matchMedia = window.matchMedia;
    vi.spyOn(window, "matchMedia").mockImplementation((query) => ({
      ...matchMedia(query),
      matches: query.includes("max-width"),
    }));
    const user = await openView("Played");
    const played = (await screen.findByText("Song of page 1")).closest(".MuiCard-root .MuiCard-root") as HTMLElement;
    expect(played).toHaveTextContent("Song · Test Artist · Test Playlist");
    expect(played).toHaveTextContent("Listeners: 12 → 15 +3");
    expect(screen.queryByRole("table")).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Top" }));
    const top = (await screen.findByText("Test Song")).closest(".MuiCard-root .MuiCard-root") as HTMLElement;
    expect(top).toHaveTextContent("4 plays · 12.5 listeners on average +1");
    expect(screen.queryByRole("table")).not.toBeInTheDocument();
  });
});
