import { configure, fireEvent } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { useLocation } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { fakeStation } from "@/mocks/data";
import { fakeAuditEntry, fakeLogEntry } from "@/mocks/handlers/logs";
import { server } from "@/mocks/server";
import { AdminLogsPage } from "@/pages/admin/logs";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { LogEntry } from "@/types/logs";

configure({ asyncUtilTimeout: 5000 });

beforeEach(() => setupAuth());

function Address() {
  const { search } = useLocation();
  return <output data-testid="address">{search}</output>;
}

function open(search = "") {
  render(
    <>
      <AdminLogsPage />
      <Address />
    </>,
    { route: `/admin/logs${search}` },
  );
  return userEvent.setup();
}

const address = () => new URLSearchParams(screen.getByTestId("address").textContent ?? "");
const messages = () =>
  within(screen.getByRole("list", { name: "Log entries" }))
    .getAllByRole("listitem")
    .map((item) => /(message|new|old) \d+/.exec(item.textContent ?? "")?.[0])
    .filter(Boolean);

/** A live view the test speaks through. Returns the addresses that were asked for. */
function liveView() {
  const encoder = new TextEncoder();
  const connections: { url: URL; send: (event: string, data: unknown) => void; end: () => void }[] = [];
  server.use(
    http.get("/api/admin/logs/stream", ({ request }) => {
      let controller: ReadableStreamDefaultController<Uint8Array>;
      const body = new ReadableStream<Uint8Array>({
        start: (created) => {
          controller = created;
        },
      });
      connections.push({
        url: new URL(request.url),
        send: (event, data) => controller.enqueue(encoder.encode(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`)),
        end: () => controller.close(),
      });
      return new HttpResponse(body, { headers: { "Content-Type": "text/event-stream" } });
    }),
  );
  return connections;
}

/** Answers from `entries` like the backend and remembers the questions. */
function logs(entries: LogEntry[], pageSize = 100) {
  const asked: URLSearchParams[] = [];
  server.use(
    http.get("/api/admin/logs", ({ request }) => {
      const query = new URL(request.url).searchParams;
      asked.push(query);
      const before = Number(query.get("before") ?? Number.POSITIVE_INFINITY);
      const older = entries.filter((entry) => entry.id < before);
      return HttpResponse.json({ entries: older.slice(0, pageSize), has_more: older.length > pageSize });
    }),
  );
  return asked;
}

describe("log", () => {
  it("puts new entries on top and holds them back while somebody reads further down", async () => {
    const connections = liveView();
    logs([fakeLogEntry(2), fakeLogEntry(1)]);
    const user = open();
    await waitFor(() => expect(connections).toHaveLength(1));
    // Nothing is lost between the list and the live view.
    expect(connections[0].url.searchParams.get("after")).toBe("2");
    expect(connections[0].url.searchParams.get("level")).toBe("info");

    connections[0].send("entry", fakeLogEntry(3));
    await waitFor(() => expect(messages()).toEqual(["message 3", "message 2", "message 1"]));

    const list = screen.getByRole("list", { name: "Log entries" });
    list.scrollTop = 300;
    fireEvent.scroll(list);
    connections[0].send("entry", fakeLogEntry(4));
    connections[0].send("entry", fakeLogEntry(5));
    const button = await screen.findByRole("button", { name: "2 new entries" });
    expect(messages()).toEqual(["message 3", "message 2", "message 1"]);

    list.scrollTo = vi.fn();
    await user.click(button);
    expect(messages()).toEqual(["message 5", "message 4", "message 3", "message 2", "message 1"]);
    expect(list.scrollTo).toHaveBeenCalledWith({ top: 0 });
  });

  it("connects again where it stopped, and starts over when entries were lost", async () => {
    const connections = liveView();
    const asked = logs([fakeLogEntry(1)]);
    open();
    await waitFor(() => expect(connections).toHaveLength(1));
    connections[0].send("entry", fakeLogEntry(2));
    await waitFor(() => expect(messages()).toHaveLength(2));
    connections[0].end();
    await waitFor(() => expect(connections).toHaveLength(2));
    expect(connections[1].url.searchParams.get("after")).toBe("2");

    expect(asked).toHaveLength(1);
    connections[1].send("missed", 40);
    await waitFor(() => expect(asked).toHaveLength(2));
    await waitFor(() => expect(connections).toHaveLength(3));
  });

  it("loads older entries page by page", async () => {
    const asked = logs(
      [5, 4, 3, 2, 1].map((id) => fakeLogEntry(id)),
      2,
    );
    const user = open("?live=0");
    await screen.findByText("message 5");
    await user.click(screen.getByRole("button", { name: "Load older entries" }));
    await screen.findByText("message 2");
    await user.click(screen.getByRole("button", { name: "Load older entries" }));
    await screen.findByText("message 1");
    expect(asked.map((query) => query.get("before"))).toEqual([null, "4", "2"]);
    expect(screen.queryByRole("button", { name: "Load older entries" })).not.toBeInTheDocument();
  });

  it("keeps the filters in the address and asks with them", async () => {
    const asked = logs([]);
    const user = open("?level=warn&q=mount");
    expect(await screen.findByText("Nothing matches these filters.")).toBeInTheDocument();
    expect(Object.fromEntries(asked[0])).toEqual({ source: "app", level: "warn", q: "mount", limit: "100" });
    expect(screen.getByRole("textbox", { name: "Search" })).toHaveValue("mount");

    await user.click(screen.getByRole("button", { name: "Only errors" }));
    await user.type(screen.getByRole("textbox", { name: "Part of the program" }), "live");
    await waitFor(() => expect(asked.at(-1)?.get("target")).toBe("live"));
    expect(asked.at(-1)?.get("level")).toBe("error");
    expect(Object.fromEntries(address())).toEqual({ level: "error", q: "mount", target: "live" });

    await user.click(screen.getByRole("button", { name: "Clear filters" }));
    await waitFor(() => expect(address().toString()).toBe(""));
    expect(screen.getByRole("textbox", { name: "Search" })).toHaveValue("");
    await waitFor(() => expect(asked.at(-1)?.get("q")).toBeNull());
  });

  it("shows all fields of an entry with the name of its station", async () => {
    server.use(http.get("/api/stations", () => HttpResponse.json([fakeStation({ id: "s1", name: "Night Radio" })])));
    logs([
      fakeLogEntry(1, {
        level: "error",
        message: "failed",
        fields: { station_id: "s1", attempts: 3, error: "timeout" },
      }),
    ]);
    const user = open("?live=0");
    const row = await screen.findByRole("button", { name: /failed/ });
    expect(row).toHaveTextContent("Error");
    await waitFor(() => expect(row).toHaveTextContent("Night Radio"));
    expect(screen.queryByText("timeout")).not.toBeInTheDocument();
    await user.click(row);
    expect(screen.getByText("timeout")).toBeInTheDocument();
    expect(screen.getByText("attempts")).toBeInTheDocument();
    expect(screen.queryByText("station_id")).not.toBeInTheDocument();
  });

  it("switches to detailed entries once they are recorded", async () => {
    const asked = logs([]);
    const user = open("?live=0");
    const detailed = await screen.findByRole("switch", { name: "Record more details" });
    await waitFor(() => expect(detailed).toBeEnabled());
    await user.click(detailed);
    await waitFor(() => expect(detailed).toBeChecked());
    await waitFor(() => expect(asked.at(-1)?.get("level")).toBeNull());
  });

  it("separates the two logs of Icecast", async () => {
    const asked = logs([]);
    const user = open();
    await user.click(await screen.findByRole("tab", { name: "Icecast" }));
    await waitFor(() => expect(asked.at(-1)?.get("source")).toBe("icecast_error"));
    await user.click(screen.getByRole("button", { name: "Connections" }));
    await waitFor(() => expect(asked.at(-1)?.get("source")).toBe("icecast_access"));
    expect(Object.fromEntries(address())).toEqual({ tab: "icecast", source: "icecast_access" });
  });

  it("downloads a day and warns when nothing is saved to disk", async () => {
    const downloaded = vi.fn();
    server.use(
      http.get("/api/admin/logs/days", () =>
        HttpResponse.json({ days: [{ source: "app", date: "2026-03-01", bytes: 2048 }], disk_error: "full" }),
      ),
      http.get("/api/admin/logs/download", ({ request }) => {
        downloaded(new URL(request.url).search);
        return HttpResponse.text("{}");
      }),
    );
    URL.createObjectURL = vi.fn(() => "blob:log");
    URL.revokeObjectURL = vi.fn();
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {});
    const user = open("?live=0");
    expect(await screen.findByText(/Logs cannot be saved to disk/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Download" }));
    await user.click(await screen.findByRole("menuitem", { name: /March 1, 2026/ }));
    await waitFor(() => expect(downloaded).toHaveBeenCalledWith("?source=app&date=2026-03-01"));
  });

  it("offers another try when the log cannot be loaded", async () => {
    server.use(http.get("/api/admin/logs", () => new HttpResponse(null, { status: 500 })));
    const user = open("?live=0");
    const retry = await screen.findByRole("button", { name: "Try again" });
    logs([fakeLogEntry(1)]);
    await user.click(retry);
    expect(await screen.findByText("message 1")).toBeInTheDocument();
  });
});

describe("activity", () => {
  it("says who did what, with what result", async () => {
    server.use(
      http.get("/api/admin/audit", () =>
        HttpResponse.json({
          entries: [
            fakeAuditEntry(4, {
              method: "DELETE",
              route: "/api/stations/{id}/mounts/{mount_id}",
              object: "/radio.mp3",
              status: 403,
              error_code: "PERMISSION_DENIED",
              token_name: "Studio",
              token_prefix: "sur_ab12",
            }),
            fakeAuditEntry(3, {
              username: "",
              method: "POST",
              route: "/api/auth/login",
              station_name: null,
              status: 401,
              error_code: "AUTH_INVALID_CREDENTIALS",
            }),
            fakeAuditEntry(2, {
              method: "POST",
              route: "/api/auth/login",
              station_name: null,
              error_code: "TWO_FACTOR_REQUIRED",
            }),
            fakeAuditEntry(1, { status: 499, error_code: null }),
          ],
          total: 4,
          page: 1,
          per_page: 50,
        }),
      ),
    );
    open("?tab=activity");
    const rows = (await screen.findAllByRole("row")).slice(1);
    const [deleted, unknown, unfinished, interrupted] = rows;
    for (const text of ["admin", "Delete mount", "/radio.mp3", "Radio One", "Refused", "Studio (sur_ab12…)"]) {
      expect(deleted).toHaveTextContent(text);
    }
    expect(unknown).toHaveTextContent("Unknown account");
    expect(unknown).toHaveTextContent("Sign-in");
    expect(unknown).toHaveTextContent("Invalid username or password");
    expect(unfinished).toHaveTextContent("Password correct, code needed");
    expect(interrupted).toHaveTextContent("Interrupted");
  });

  it("filters by whole days and goes back to the first page", async () => {
    const asked: URLSearchParams[] = [];
    server.use(
      http.get("/api/admin/audit", ({ request }) => {
        const query = new URL(request.url).searchParams;
        asked.push(query);
        return HttpResponse.json({ entries: [fakeAuditEntry(1)], total: 120, page: 1, per_page: 50 });
      }),
    );
    const user = open("?tab=activity&from=2026-03-01&to=2026-03-01&page=2");
    await screen.findByText("Radio One");
    expect(asked[0].get("page")).toBe("2");
    expect(asked[0].get("from")).toBe(new Date(2026, 2, 1).toISOString());
    expect(asked[0].get("to")).toBe(new Date(2026, 2, 2).toISOString());

    await user.type(screen.getByRole("textbox", { name: "Search" }), "studio");
    await waitFor(() => expect(asked.at(-1)?.get("q")).toBe("studio"));
    expect(asked.at(-1)?.get("page")).toBe("1");
    await user.click(screen.getByRole("button", { name: "Next page" }));
    await waitFor(() => expect(address().get("page")).toBe("2"));
  });
});
