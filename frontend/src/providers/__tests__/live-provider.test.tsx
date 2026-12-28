import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, render, renderHook, waitFor } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import type { ReactNode } from "react";
import { useState } from "react";
import { I18nextProvider } from "react-i18next";
import { MemoryRouter } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { api } from "@/lib/api";
import type * as Constants from "@/lib/constants";
import { fakeAuthResponse } from "@/mocks/accounts";
import { fakeQueueItem, fakeStreamStatus } from "@/mocks/data";
import { server } from "@/mocks/server";
import { AuthProvider } from "@/providers/auth-provider";
import { LiveProvider, useLiveSocketConnected, useLiveStation, useLiveStatusUpdater } from "@/providers/live-provider";
import { SnackbarProvider } from "@/providers/snackbar-provider";
import { ThemeProvider } from "@/providers/theme-provider";
import { setupAuth } from "@/test/test-utils";

const { RECONNECT_MS } = vi.hoisted(() => ({ RECONNECT_MS: 7 }));

vi.mock("@/lib/constants", async (original) => ({
  ...(await original<typeof Constants>()),
  WS_RECONNECT_BASE_MS: RECONNECT_MS,
}));

function createWrapper() {
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return function Wrapper({ children }: { children: ReactNode }) {
    return (
      <QueryClientProvider client={queryClient}>
        <I18nextProvider i18n={i18n}>
          <ThemeProvider>
            <MemoryRouter>
              <AuthProvider>
                <SnackbarProvider>
                  <LiveProvider>{children}</LiveProvider>
                </SnackbarProvider>
              </AuthProvider>
            </MemoryRouter>
          </ThemeProvider>
        </I18nextProvider>
      </QueryClientProvider>
    );
  };
}

function getWS(): MockWebSocket {
  const MockWS = globalThis.WebSocket as unknown as typeof MockWebSocket;
  return MockWS.instances[0];
}

class MockWebSocket {
  static instances: MockWebSocket[] = [];
  /** How the server answers the token. */
  static onAuth: (socket: MockWebSocket, token: string) => void = (socket) => socket.accept();
  static OPEN = 1;
  static CONNECTING = 0;
  static CLOSING = 2;
  static CLOSED = 3;
  onopen: (() => void) | null = null;
  onclose: ((e: { code: number }) => void) | null = null;
  onmessage: ((e: { data: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  readyState = 1;
  closeCalled = false;
  sentCommands: string[] = [];

  constructor(public url: string) {
    MockWebSocket.instances.push(this);
    Promise.resolve().then(() => this.onopen?.());
  }

  send(data: string) {
    this.sentCommands.push(data);
    const parsed = JSON.parse(data);
    if (parsed.type === "auth") {
      Promise.resolve().then(() => MockWebSocket.onAuth(this, parsed.token));
    }
  }

  accept() {
    this.onmessage?.({ data: JSON.stringify({ type: "auth_ok" }) });
  }

  refuse() {
    this.onmessage?.({ data: JSON.stringify({ type: "error", code: "UNAUTHORIZED", data: "unauthorized" }) });
    this.onclose?.({ code: 1005 });
  }

  close() {
    this.closeCalled = true;
    this.readyState = 3;
  }

  static clear() {
    MockWebSocket.instances = [];
    MockWebSocket.onAuth = (socket) => socket.accept();
  }

  /** The tokens of all connections so far. */
  static tokens() {
    return MockWebSocket.instances.flatMap((socket) =>
      socket.sentCommands.slice(0, 1).map((command) => JSON.parse(command).token),
    );
  }
}

/** Answers a refresh with `fresh-access` and counts how often that happens. */
function renewals(answer: () => Promise<number> | number = () => 200) {
  const renewed = vi.fn();
  server.use(
    http.post("/api/auth/refresh", async () => {
      renewed();
      const status = await answer();
      if (status !== 200) return HttpResponse.json(null, { status });
      return HttpResponse.json({
        ...fakeAuthResponse(),
        access_token: "fresh-access",
        refresh_token: "fresh-refresh",
      });
    }),
  );
  return renewed;
}

beforeEach(() => {
  server.resetHandlers();
  setupAuth();
  MockWebSocket.clear();
  vi.stubGlobal("WebSocket", MockWebSocket);
});

describe("LiveProvider", () => {
  it("applies confirmed REST status without clearing the queue or blocking subsequent WebSocket updates", async () => {
    const { result } = renderHook(() => ({ station: useLiveStation("s1"), updateStatus: useLiveStatusUpdater() }), {
      wrapper: createWrapper(),
    });
    await waitFor(() => expect(getWS()).toBeDefined());
    const queue = [fakeQueueItem({ station_id: "s1" })];
    act(() => getWS().onmessage?.({ data: JSON.stringify({ type: "queue_update", station_id: "s1", data: queue }) }));
    const stopped = fakeStreamStatus({ playing: false });
    act(() => result.current.updateStatus("s1", stopped));
    expect(result.current.station.status).toEqual(stopped);
    expect(result.current.station.queue).toEqual(queue);
    const live = fakeStreamStatus({ playing: true, elapsed: 10 });
    act(() =>
      getWS().onmessage?.({
        data: JSON.stringify({ type: "status", station_id: "s1", data: { type: "state", data: live } }),
      }),
    );
    expect(result.current.station.status).toEqual(live);
    expect(result.current.station.queue).toEqual(queue);
  });

  it("connects and subscribes to a station", async () => {
    const { result } = renderHook(() => useLiveStation("s1"), { wrapper: createWrapper() });
    await waitFor(() => expect(result.current.connected).toBe(false));
    const ws = getWS();
    expect(ws).toBeDefined();
    await waitFor(() => {
      expect(ws.sentCommands.some((c) => JSON.parse(c).type === "subscribe")).toBe(true);
    });
  });

  it("updates status and queue from station messages", async () => {
    const { result } = renderHook(() => useLiveStation("s1"), { wrapper: createWrapper() });
    await waitFor(() => expect(result.current.connected).toBe(false));
    const ws = getWS();

    ws.onmessage?.({
      data: JSON.stringify({
        type: "status",
        station_id: "s1",
        data: {
          type: "state",
          data: {
            playing: true,
            song_index: 0,
            total: 10,
            elapsed: 30,
            title: "Test Song",
            artist: "Test Artist",
            artists: ["Test Artist"],
            duration: 200,
          },
        },
      }),
    });
    await waitFor(() => expect(result.current.status?.title).toBe("Test Song"));
    expect(result.current.connected).toBe(true);

    ws.onmessage?.({
      data: JSON.stringify({
        type: "queue_update",
        station_id: "s1",
        data: [
          {
            id: "q1",
            song_id: "s1",
            title: "Q Song",
            station_id: "s1",
            position: 0,
            artist: "A",
            artists: ["A"],
            album: "B",
            duration: 200,
            has_cover: false,
            mime_type: "audio/mpeg",
            origin_playlist_id: null,
            playlist_name: null,
            is_auto_dj: false,
          },
        ],
      }),
    });
    await waitFor(() => expect(result.current.queue).toHaveLength(1));
  });

  it("updates listeners from listener messages", async () => {
    const { result } = renderHook(() => useLiveStation("s1"), { wrapper: createWrapper() });
    await waitFor(() => expect(result.current.connected).toBe(false));
    const ws = getWS();

    ws.onmessage?.({
      data: JSON.stringify({
        type: "listeners",
        station_id: "s1",
        listeners: 42,
        updated_at: "2026-01-01T00:00:00Z",
        online: true,
      }),
    });
    await waitFor(() => expect(result.current.listeners?.listeners).toBe(42));
  });

  it("unsubscribes when a consumer stops using a station", async () => {
    let setVisible: (v: boolean) => void;
    function Harness() {
      const [visible, set] = useState(true);
      setVisible = set;
      return visible ? <Consumer /> : null;
    }
    function Consumer() {
      useLiveStation("s1");
      return null;
    }

    const view = render(<Harness />, { wrapper: createWrapper() });
    const ws = getWS();
    await waitFor(() => expect(ws.sentCommands.some((c) => JSON.parse(c).type === "subscribe")).toBe(true));
    setVisible!(false);
    await waitFor(() => expect(ws.sentCommands.some((c) => JSON.parse(c).type === "unsubscribe")).toBe(true));
    view.unmount();
  });

  it("keeps queue state when only one of two subscribers unmounts", async () => {
    let qLen: number | null = null;
    let setExtraVisible: (v: boolean) => void;
    function Primary() {
      const { queue } = useLiveStation("s1");
      qLen = queue ? queue.length : null;
      return null;
    }
    function Secondary() {
      useLiveStation("s1");
      return null;
    }
    function Harness() {
      const [extra, setExtra] = useState(true);
      setExtraVisible = setExtra;
      return (
        <>
          <Primary />
          {extra ? <Secondary /> : null}
        </>
      );
    }

    render(<Harness />, { wrapper: createWrapper() });
    const ws = getWS();
    await waitFor(() => expect(ws.sentCommands.some((c) => JSON.parse(c).type === "subscribe")).toBe(true));

    ws.onmessage?.({
      data: JSON.stringify({
        type: "queue_update",
        station_id: "s1",
        data: [
          {
            id: "q1",
            song_id: "s1",
            station_id: "s1",
            position: 0,
            title: "T",
            artist: "A",
            artists: ["A"],
            album: "B",
            duration: 200,
            has_cover: false,
            mime_type: "audio/mpeg",
            origin_playlist_id: null,
            playlist_name: null,
            is_auto_dj: false,
          },
        ],
      }),
    });
    await waitFor(() => expect(qLen).toBe(1));

    setExtraVisible!(false);
    await new Promise((r) => setTimeout(r, 50));

    expect(ws.sentCommands.some((c) => JSON.parse(c).type === "unsubscribe")).toBe(false);
    expect(qLen).toBe(1);
  });

  it("useLiveSocketConnected reports socket state", async () => {
    const { result } = renderHook(() => useLiveSocketConnected(), { wrapper: createWrapper() });
    await waitFor(() => expect(result.current).toBe(true));
  });

  it("returns defaults when stationId is undefined", () => {
    const { result } = renderHook(() => useLiveStation(undefined), { wrapper: createWrapper() });
    expect(result.current.connected).toBe(false);
    expect(result.current.status).toBeNull();
    expect(result.current.queue).toBeNull();
  });

  it("renews a refused token once, together with requests, and connects with the new one", async () => {
    let finish = () => {};
    const gate = new Promise<void>((resolve) => {
      finish = resolve;
    });
    const renewed = renewals(async () => {
      await gate;
      return 200;
    });
    const refusedRequest = vi.fn();
    server.use(
      http.get("/api/test-shared", ({ request }) => {
        if (request.headers.get("Authorization") === "Bearer fresh-access") return HttpResponse.json({ ok: true });
        refusedRequest();
        return HttpResponse.json(null, { status: 401 });
      }),
    );
    MockWebSocket.onAuth = (socket, token) => (token === "fresh-access" ? socket.accept() : socket.refuse());
    const { result } = renderHook(() => useLiveSocketConnected(), { wrapper: createWrapper() });
    await waitFor(() => expect(renewed).toHaveBeenCalled());
    const request = api.get("/test-shared");
    await waitFor(() => expect(refusedRequest).toHaveBeenCalled());
    finish();

    expect((await request).data).toEqual({ ok: true });
    await waitFor(() => expect(result.current).toBe(true));
    expect(MockWebSocket.tokens()).toEqual(["mock-token", "fresh-access"]);
    expect(renewed).toHaveBeenCalledOnce();
    expect(localStorage.getItem("refresh_token")).toBe("fresh-refresh");
    expect(document.body).not.toHaveTextContent("Please sign in to continue.");
  });

  it("does not send a token again that has expired while the socket was open", async () => {
    const expired = `header.${btoa(JSON.stringify({ exp: 1_000_000_000 }))}.signature`;
    localStorage.setItem("access_token", expired);
    const renewed = renewals();
    const { result } = renderHook(() => useLiveSocketConnected(), { wrapper: createWrapper() });
    await waitFor(() => expect(result.current).toBe(true));
    act(() => getWS().onclose?.({ code: 1005 }));
    expect(result.current).toBe(false);
    await waitFor(() => expect(result.current).toBe(true));
    expect(MockWebSocket.tokens()).toEqual([expired, "fresh-access"]);
    expect(renewed).toHaveBeenCalledOnce();
  });

  it("stays signed in and tries again while the server cannot renew the token", async () => {
    const answers = [503, 502];
    const renewed = renewals(() => answers.shift() ?? 200);
    MockWebSocket.onAuth = (socket, token) => (token === "fresh-access" ? socket.accept() : socket.refuse());
    const { result } = renderHook(() => useLiveSocketConnected(), { wrapper: createWrapper() });
    await waitFor(() => expect(result.current).toBe(true));
    expect(renewed).toHaveBeenCalledTimes(3);
    expect(MockWebSocket.tokens()).toEqual(["mock-token", "fresh-access"]);
  });

  it("signs out when the session has ended", async () => {
    const renewed = renewals(() => 401);
    MockWebSocket.onAuth = (socket) => socket.refuse();
    renderHook(() => useLiveSocketConnected(), { wrapper: createWrapper() });
    await waitFor(() => expect(localStorage.getItem("access_token")).toBeNull());
    await new Promise((resolve) => setTimeout(resolve, RECONNECT_MS * 10));
    expect(MockWebSocket.tokens()).toEqual(["mock-token"]);
    expect(renewed).toHaveBeenCalledOnce();
  });

  it("waits longer each time until the server has accepted the sign-in", async () => {
    const timer = vi.spyOn(globalThis, "setTimeout");
    const waits = () =>
      timer.mock.calls
        .map(([, delay]) => delay ?? 0)
        .filter((delay) => Number.isInteger(Math.log2(delay / RECONNECT_MS)));
    // The connection opens every time, but breaks before the answer.
    MockWebSocket.onAuth = (socket) => socket.onclose?.({ code: 1006 });
    const { result } = renderHook(() => useLiveSocketConnected(), { wrapper: createWrapper() });
    await waitFor(() => expect(waits().length).toBeGreaterThanOrEqual(3));
    expect(waits().slice(0, 3)).toEqual([RECONNECT_MS, 2 * RECONNECT_MS, 4 * RECONNECT_MS]);

    MockWebSocket.onAuth = (socket) => socket.accept();
    await waitFor(() => expect(result.current).toBe(true));
    const before = waits().length;
    act(() => MockWebSocket.instances.at(-1)?.onclose?.({ code: 1006 }));
    expect(waits()[before]).toBe(RECONNECT_MS);
    timer.mockRestore();
  });
});
