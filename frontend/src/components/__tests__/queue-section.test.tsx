import { within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { useReorderQueue } from "@/hooks/use-station-queue";
import { fakeQueueItem } from "@/mocks/data";
import { server } from "@/mocks/server";
import { QueueSection } from "@/pages/stations/queue-section";
import { render, screen, setupAuth, waitFor } from "@/test/test-utils";
import { fakeTtsBlock } from "./fake-tts-block";

beforeEach(() => {
  server.resetHandlers();
  setupAuth();
});

const baseQueueItem = {
  id: "q1",
  station_id: "s1",
  song_id: "s1",
  position: 0,
  title: "Test Song",
  artist: "Test Artist",
  album: "Test Album",
  duration: 200,
  has_cover: false,
  mime_type: "audio/mpeg",
  origin_playlist_id: null,
  playlist_name: null,
  is_auto_dj: false,
  kind: "song" as const,
  tts: null,
  jingle: null,
};

describe("QueueSection", () => {
  it("waits for bulk deletion and keeps failed selections for retry", async () => {
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    let started = false;
    server.use(
      http.delete("/api/stations/s1/queue/q1", async () => {
        started = true;
        await gate;
        return HttpResponse.json({ code: "INTERNAL" }, { status: 500 });
      }),
    );
    render(
      <QueueSection
        stationId="s1"
        queueSections={{ played: [], nowPlaying: null, upcoming: [baseQueueItem] }}
        streamStatus={null}
        playing={false}
        connected={false}
        elapsed={0}
        httpSkip={{ isPending: false, mutate: vi.fn() }}
        reorderQueue={{ isPending: false, mutate: vi.fn() }}
        removePlaylistFromQueue={{ isPending: false, mutate: vi.fn() }}
        handleRemoveFromQueue={vi.fn()}
        handleReAddToQueue={vi.fn()}
        setQueueAddOpen={vi.fn()}
      />,
    );
    const user = userEvent.setup();
    await user.click(await screen.findByRole("checkbox"));
    await user.click(screen.getByRole("button", { name: /delete selected/i }));
    const dialog = screen.getByRole("dialog");
    await user.click(within(dialog).getByRole("button", { name: /^delete$/i }));
    await waitFor(() => expect(started).toBe(true));
    expect(within(dialog).getByRole("button", { name: /^delete$/i })).toBeDisabled();
    release();
    await waitFor(() => expect(within(dialog).getByRole("button", { name: /^delete$/i })).toBeEnabled());
    expect(screen.getByRole("dialog")).toBeInTheDocument();
  });
  it("shows empty state when queue is empty", async () => {
    render(
      <QueueSection
        stationId="s1"
        queueSections={{ played: [], nowPlaying: null, upcoming: [] }}
        streamStatus={null}
        playing={false}
        connected={false}
        elapsed={0}
        httpSkip={{ isPending: false, mutate: vi.fn() }}
        reorderQueue={{ isPending: false, mutate: vi.fn() }}
        removePlaylistFromQueue={{ isPending: false, mutate: vi.fn() }}
        handleRemoveFromQueue={vi.fn()}
        handleReAddToQueue={vi.fn()}
        setQueueAddOpen={vi.fn()}
      />,
    );
    await waitFor(() => expect(screen.getByText(/queue is empty/i)).toBeInTheDocument(), { timeout: 5000 });
  });

  it("renders queue with items", async () => {
    render(
      <QueueSection
        stationId="s1"
        queueSections={{ played: [], nowPlaying: baseQueueItem, upcoming: [baseQueueItem] }}
        streamStatus={{
          playing: true,
          queue_item_id: baseQueueItem.id,
          song_index: 0,
          total: 1,
          elapsed: 30,
          title: "Test Song",
          artist: "Test Artist",
          duration: 200,
          live: null,
        }}
        connected={true}
        playing={true}
        elapsed={30}
        httpSkip={{ isPending: false, mutate: vi.fn() }}
        reorderQueue={{ isPending: false, mutate: vi.fn() }}
        removePlaylistFromQueue={{ isPending: false, mutate: vi.fn() }}
        handleRemoveFromQueue={vi.fn()}
        handleReAddToQueue={vi.fn()}
        setQueueAddOpen={vi.fn()}
      />,
    );
    await waitFor(() => expect(screen.getAllByText("Test Song").length).toBeGreaterThanOrEqual(1), { timeout: 5000 });
    expect(screen.getByText(/play queue/i)).toBeInTheDocument();
  });

  it("renders add from library button", async () => {
    render(
      <QueueSection
        stationId="s1"
        queueSections={{ played: [], nowPlaying: baseQueueItem, upcoming: [baseQueueItem] }}
        streamStatus={null}
        playing={false}
        connected={false}
        elapsed={0}
        httpSkip={{ isPending: false, mutate: vi.fn() }}
        reorderQueue={{ isPending: false, mutate: vi.fn() }}
        removePlaylistFromQueue={{ isPending: false, mutate: vi.fn() }}
        handleRemoveFromQueue={vi.fn()}
        handleReAddToQueue={vi.fn()}
        setQueueAddOpen={vi.fn()}
      />,
    );
    await waitFor(() => expect(screen.getByText(/add from library/i)).toBeInTheDocument(), { timeout: 5000 });
  });

  const renderQueue = (queueSections: React.ComponentProps<typeof QueueSection>["queueSections"]) => {
    function Queue() {
      const reorderQueue = useReorderQueue("s1");
      return (
        <QueueSection
          stationId="s1"
          queueSections={queueSections}
          streamStatus={null}
          playing={false}
          connected={false}
          elapsed={0}
          httpSkip={{ isPending: false, mutate: vi.fn() }}
          reorderQueue={reorderQueue}
          removePlaylistFromQueue={{ isPending: false, mutate: vi.fn() }}
          handleRemoveFromQueue={vi.fn()}
          handleReAddToQueue={vi.fn()}
          setQueueAddOpen={vi.fn()}
        />
      );
    }
    render(<Queue />);
    return userEvent.setup();
  };
  const songTitles = () => screen.getAllByText(/^Song [AB]$/).map((el) => el.textContent);

  it("inserts a TTS block before the chosen song", async () => {
    let body: unknown;
    server.use(
      http.get("/api/stations/s1/tts/templates", () =>
        HttpResponse.json([{ id: "t1", name: "Station ID", kind: "handlebars" }]),
      ),
      http.post("/api/stations/s1/tts/blocks", async ({ request }) => {
        body = await request.json();
        return HttpResponse.json({ id: "new" }, { status: 201 });
      }),
    );
    const user = renderQueue({ played: [], nowPlaying: null, upcoming: [baseQueueItem] });

    await user.click(screen.getByTestId("MoreVertIcon"));
    await user.click(await screen.findByRole("menuitem", { name: "Insert TTS before" }));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByRole("button", { name: "Add" })).toBeDisabled();
    await user.click(await within(dialog).findByRole("combobox"));
    await user.click(await screen.findByRole("option", { name: "Station ID" }));
    await user.click(within(dialog).getByRole("button", { name: "Add" }));

    await waitFor(() => expect(body).toEqual({ template_id: "t1", queue_item_id: "q1", placement: "before" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  });

  it("counts songs only and shows why a TTS block failed", async () => {
    renderQueue({
      played: [fakeTtsBlock({ title: "Played block" })],
      nowPlaying: null,
      upcoming: [
        fakeQueueItem({ id: "a", title: "Song A" }),
        fakeTtsBlock({ title: "Broken block" }, { status: "failed", text: null, error: "Quota exceeded" }),
      ],
    });
    expect(screen.getByText("UPCOMING (1)")).toBeInTheDocument();
    expect(screen.getByText("PLAYED (0)")).toBeInTheDocument();
    expect(screen.getByText("Error · Quota exceeded")).toBeInTheDocument();
    expect(screen.queryByTitle("Add to queue again")).not.toBeInTheDocument();
  });

  it("returns to the previous order when the server refuses to reorder a chart playlist", async () => {
    let submitted: unknown;
    server.use(
      http.put("/api/stations/s1/queue/reorder", async ({ request }) => {
        submitted = await request.json();
        return HttpResponse.json({ code: "CHART_ORDER_LOCKED" }, { status: 409 });
      }),
    );
    const user = renderQueue({
      played: [],
      nowPlaying: null,
      upcoming: [fakeQueueItem({ id: "a", title: "Song A" }), fakeQueueItem({ id: "b", title: "Song B" })],
    });

    await user.click(screen.getAllByTestId("MoreVertIcon")[1]);
    await user.click(await screen.findByRole("menuitem", { name: "Move to top" }));

    expect(await screen.findByText("A chart playlist always plays in its own order")).toBeInTheDocument();
    expect(submitted).toEqual({ queue_item_ids: ["b", "a"] });
    expect(songTitles()).toEqual(["Song A", "Song B"]);
  });
});
