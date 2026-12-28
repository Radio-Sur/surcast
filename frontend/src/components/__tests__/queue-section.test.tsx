import { fireEvent, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { useReorderQueue } from "@/hooks/use-station-queue";
import { fakeQueueItem } from "@/mocks/data";
import { fakeJingle, seedJingleSet } from "@/mocks/handlers/jingles";
import { server } from "@/mocks/server";
import { QueueSection } from "@/pages/stations/queue-section";
import { render, screen, setupAuth, waitFor } from "@/test/test-utils";
import { fakeJingleBlock } from "./fake-jingle-block";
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
  artists: ["Test Artist"],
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
          artists: ["Test Artist"],
          duration: 200,
          live: null,
          recovering: false,
          emergency: null,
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

  const renderQueue = (queueSections: React.ComponentProps<typeof QueueSection>["queueSections"], readOnly = false) => {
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
          readOnly={readOnly}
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

  describe("one-off text", () => {
    const openDialog = async (templates: { id: string; name: string; kind: string }[]) => {
      const bodies: unknown[] = [];
      server.use(
        http.get("/api/stations/s1/tts/templates", () => HttpResponse.json(templates)),
        http.post("/api/stations/s1/tts/blocks", async ({ request }) => {
          bodies.push(await request.json());
          return HttpResponse.json({ id: "new" }, { status: 201 });
        }),
      );
      const user = renderQueue({ played: [], nowPlaying: null, upcoming: [baseQueueItem] });
      await user.click(screen.getByRole("button", { name: "Add TTS" }));
      return { user, bodies, dialog: within(await screen.findByRole("dialog")) };
    };

    it("is read without a template, with tags put in at the cursor", async () => {
      const { user, bodies, dialog } = await openDialog([{ id: "t1", name: "Weather", kind: "handlebars" }]);
      await user.click(dialog.getByRole("button", { name: "One-off text" }));
      const add = dialog.getByRole("button", { name: "Add" });
      expect(add).toBeDisabled();
      const text = dialog.getByRole<HTMLTextAreaElement>("textbox", { name: /What to read/ });
      await user.type(text, "Now  and more");
      text.setSelectionRange(4, 4);
      await user.click(dialog.getByRole("button", { name: "Insert a tag" }));
      await user.click(await dialog.findByRole("button", { name: /^\{\{next\.title\}\}/ }));
      expect(text).toHaveValue("Now {{next.title}} and more");

      // Looking at the templates loses nothing.
      await user.click(dialog.getByRole("button", { name: "Saved template" }));
      expect(add).toBeDisabled();
      await user.click(dialog.getByRole("button", { name: "One-off text" }));
      await user.type(dialog.getByRole("textbox", { name: "Title (optional)" }), "Concert");
      await user.click(add);
      await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
      const one_off = {
        name: "Concert",
        kind: "handlebars",
        content: "Now {{next.title}} and more",
        language: "en-US",
        voices: {},
      };
      expect(bodies).toEqual([{ one_off }]);
    });

    it("comes first without any template, and stays when one clicks beside the dialog", async () => {
      const { user, dialog } = await openDialog([]);
      const text = await dialog.findByRole("textbox", { name: /What to read/ });
      await user.type(text, "Hello");
      const backdrop = document.querySelector(".MuiDialog-container") as HTMLElement;
      await user.click(backdrop);
      expect(text).toHaveValue("Hello");
      expect(text).toBeInTheDocument();
      await user.clear(text);
      await user.click(backdrop);
      await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    });

    it("lets administrators hear it first, and nobody else write scripts", async () => {
      const previews: unknown[] = [];
      server.events.on("request:start", async ({ request }) => {
        if (request.url.endsWith("/admin/tts/preview")) previews.push(await request.clone().json());
      });
      const { user, dialog } = await openDialog([]);
      await user.type(await dialog.findByRole("textbox", { name: /What to read/ }), "Hello");
      await user.click(await dialog.findByRole("button", { name: "Listen" }));
      expect(await dialog.findByText("Sample announcement")).toBeInTheDocument();
      expect(previews).toEqual([
        { kind: "handlebars", content: "Hello", language: "en-US", voices: {}, synthesize: true },
      ]);
      expect(dialog.getByRole("button", { name: "Python" })).toBeInTheDocument();
      expect(dialog.getByRole("button", { name: "Voice" })).toBeInTheDocument();
      server.events.removeAllListeners();
    });

    it("is there for everybody who may change the queue", async () => {
      setupAuth({
        role: "user",
        permissions: {
          all: false,
          global: [],
          every_station: ["station.view", "station.queue"],
          stations: {},
          every_playlist: [],
          playlists: {},
        },
      });
      const { dialog } = await openDialog([]);
      expect(await dialog.findByRole("textbox", { name: /What to read/ })).toBeInTheDocument();
      for (const name of ["Python", "Voice", "Listen"]) {
        expect(dialog.queryByRole("button", { name })).not.toBeInTheDocument();
      }
    });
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

  const captureJingles = () => {
    const bodies: unknown[] = [];
    server.use(
      http.post("/api/stations/s1/jingles/queue", async ({ request }) => {
        bodies.push(await request.json());
        return HttpResponse.json({ id: "new" }, { status: 201 });
      }),
    );
    return bodies;
  };
  const choose = async (user: ReturnType<typeof userEvent.setup>, field: RegExp, option: string) => {
    const dialog = within(await screen.findByRole("dialog"));
    await user.click(await dialog.findByRole("combobox", { name: field }));
    await user.click(await screen.findByRole("option", { name: option }));
  };

  it("adds the next jingle of a set to the end, or a certain one over a chosen item", async () => {
    const bodies = captureJingles();
    const jingles = [fakeJingle({ id: "j1", name: "Morning" }), fakeJingle({ id: "j2", name: "Old", enabled: false })];
    seedJingleSet({ id: "set-1", station_id: "s1", name: "Idents", jingles });
    seedJingleSet({ station_id: "s1", name: "Empty set" });
    const user = renderQueue({ played: [], nowPlaying: null, upcoming: [baseQueueItem] });

    await user.click(screen.getByRole("button", { name: "Add jingle" }));
    await choose(user, /Jingle set/, "Idents");
    expect(screen.getByText("It will play at the end of the queue.")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Add" }));
    await waitFor(() => expect(bodies).toEqual([{ set_id: "set-1" }]));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

    await user.click(screen.getByTestId("MoreVertIcon"));
    await user.click(await screen.findByRole("menuitem", { name: "Insert jingle after" }));
    await choose(user, /Jingle set/, "Idents");
    await choose(user, /^Jingle( \*)?$/, "Old (switched off)");
    await user.click(screen.getByRole("button", { name: "Over the current audio" }));
    const offset = screen.getByRole("spinbutton", { name: "Ends how many seconds before the end" });
    await user.clear(offset);
    expect(screen.getByRole("button", { name: "Add" })).toBeDisabled();
    await user.type(offset, "2.5");
    fireEvent.change(screen.getByRole("slider"), { target: { value: -20 } });
    expect(screen.getByText("It ends 2.5 s before the end, or before the next song fades in.")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Add" }));
    await waitFor(() =>
      expect(bodies[1]).toEqual({
        jingle_id: "j2",
        queue_item_id: "q1",
        placement: "after",
        mode: "overlay",
        overlay_offset_ms: 2500,
        duck: true,
        duck_db: -20,
        overlay_target: "song",
        lead_in_ms: 5000,
        lead_out_ms: 10_000,
        keep_in_recordings: false,
      }),
    );
  });

  it("adds a jingle that stays in recordings", async () => {
    const bodies = captureJingles();
    seedJingleSet({ id: "set-1", station_id: "s1", name: "Idents", jingles: [fakeJingle()] });
    const user = renderQueue({ played: [], nowPlaying: null, upcoming: [baseQueueItem] });
    await user.click(screen.getByRole("button", { name: "Add jingle" }));
    await choose(user, /Jingle set/, "Idents");
    await user.click(screen.getByRole("checkbox", { name: "Keep in recordings" }));
    await user.click(screen.getByRole("button", { name: "Add" }));
    await waitFor(() => expect(bodies).toEqual([{ set_id: "set-1", keep_in_recordings: true }]));
  });

  it("plays TTS over the current audio at once and explains a refusal", async () => {
    const bodies: unknown[] = [];
    let code = "STREAM_NOT_PLAYING";
    server.use(
      http.get("/api/stations/s1/tts/templates", () =>
        HttpResponse.json([{ id: "t1", name: "Weather", kind: "handlebars" }]),
      ),
      http.post("/api/stations/s1/tts/blocks", async ({ request }) => {
        bodies.push(await request.json());
        return HttpResponse.json({ code }, { status: 409 });
      }),
    );
    const user = renderQueue({ played: [], nowPlaying: null, upcoming: [baseQueueItem] });
    await user.click(screen.getByRole("button", { name: "Add TTS" }));
    await choose(user, /Template/, "Weather");
    await user.click(screen.getByRole("button", { name: "Over the current audio" }));
    await user.click(screen.getByRole("button", { name: "Play now" }));
    expect(await screen.findByText(/Nothing is playing now/)).toBeInTheDocument();
    expect(bodies[0]).toMatchObject({ template_id: "t1", mode: "overlay", duck_db: -12 });
    expect(bodies[0]).not.toHaveProperty("queue_item_id");

    code = "LIVE_ON_AIR";
    await user.click(screen.getByRole("button", { name: "Play now" }));
    expect(await screen.findByText(/nothing is played over a live show/)).toBeInTheDocument();
    expect(screen.queryByText(/Nothing is playing now/)).not.toBeInTheDocument();
    // The advice given can be followed in the same dialog.
    await user.click(screen.getByRole("button", { name: "As its own item" }));
    expect(screen.queryByText(/nothing is played over a live show/)).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Add" })).toBeEnabled();
  });

  it("shows jingles as turns of their own and overlays as a part of what they lie over", async () => {
    const user = renderQueue({
      played: [],
      nowPlaying: null,
      upcoming: [
        fakeTtsBlock({ id: "o", title: "Weather" }, { mode: "overlay", anchor_item_id: "a" }),
        fakeQueueItem({ id: "a", title: "Song A" }),
        fakeJingleBlock({ id: "j", title: "Ident" }),
        fakeQueueItem({ id: "b", title: "Song B" }),
      ],
    });
    expect(screen.getByText("UPCOMING (2)")).toBeInTheDocument();
    expect(screen.getByText("Jingle · Idents")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Move Ident" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Move Weather" })).not.toBeInTheDocument();
    const overlay = screen.getByText("Weather").closest("[data-overlay]") as HTMLElement;
    expect(overlay).toHaveTextContent("Over the beginning, 1 s after the start");
    expect(screen.getByText("Song A").compareDocumentPosition(overlay)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
    expect(screen.getByText("Ident").compareDocumentPosition(overlay)).toBe(Node.DOCUMENT_POSITION_PRECEDING);

    await user.click(within(overlay).getByRole("button", { name: "Actions" }));
    const menu = await screen.findByRole("menu");
    expect(within(menu).queryByRole("menuitem", { name: /^Insert/ })).not.toBeInTheDocument();
    await user.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("menu")).not.toBeInTheDocument());

    // Speech can lie over a jingle, or stand beside it.
    const jingle = screen.getByText("Ident").closest("[style]") as HTMLElement;
    await user.click(within(jingle).getByRole("button", { name: "Actions" }));
    expect(await screen.findByRole("menuitem", { name: "Insert TTS before" })).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "Generate again" })).not.toBeInTheDocument();
  });

  it("marks the rows of an ad break and keeps them together", async () => {
    const user = renderQueue({
      played: [],
      nowPlaying: null,
      upcoming: [
        // The song before the break is on air.
        fakeJingleBlock({ id: "o", title: "Ad ident" }, { ad_break: true, anchor_item_id: "gone", placement: "after" }),
        fakeJingleBlock(
          { id: "s", title: "Sale" },
          {
            ad_break: true,
            anchor_item_id: "gone",
            placement: "after",
            set_name: "Spring",
            campaign: { id: "c", advertiser: "Acme" },
          },
        ),
        fakeTtsBlock(
          { id: "t", title: "After the ads" },
          { ad_break: true, anchor_item_id: "gone", placement: "after" },
        ),
        fakeQueueItem({ id: "a", title: "Song A" }),
      ],
    });
    expect(screen.getAllByText("ad")).toHaveLength(3);
    expect(screen.getByText("Acme · Spring")).toBeInTheDocument();
    expect(screen.getByText("Jingle · Idents")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Move (Sale|Ad ident|After the ads)/ })).not.toBeInTheDocument();
    for (const row of [1, 2]) {
      await user.click(screen.getAllByRole("button", { name: "Actions" })[row]);
      const menu = await screen.findByRole("menu");
      expect(within(menu).queryByRole("menuitem", { name: /^Insert/ })).not.toBeInTheDocument();
      expect(within(menu).getByRole("menuitem", { name: "Delete" })).toBeInTheDocument();
      await user.keyboard("{Escape}");
      await waitFor(() => expect(screen.queryByRole("menu")).not.toBeInTheDocument());
    }
  });

  it("carries overlays along when their song moves", async () => {
    let submitted: unknown;
    server.use(
      http.put("/api/stations/s1/queue/reorder", async ({ request }) => {
        submitted = await request.json();
        return new HttpResponse(null, { status: 204 });
      }),
    );
    const user = renderQueue({
      played: [],
      nowPlaying: null,
      upcoming: [
        fakeQueueItem({ id: "a", title: "Song A" }),
        fakeTtsBlock({ id: "o" }, { mode: "overlay", anchor_item_id: "b" }),
        fakeQueueItem({ id: "b", title: "Song B" }),
      ],
    });
    const songB = screen.getByText("Song B").closest("[style]") as HTMLElement;
    await user.click(within(songB).getAllByTestId("MoreVertIcon")[0]);
    await user.click(await screen.findByRole("menuitem", { name: "Move to top" }));
    await waitFor(() => expect(submitted).toEqual({ queue_item_ids: ["o", "b", "a"] }));
  });

  it("puts overlays of the current song to it, not among the played ones", () => {
    const overlay = fakeJingleBlock({ id: "o", title: "Whoosh" }, { mode: "overlay", anchor_item_id: "q1" });
    renderQueue({ played: [overlay], nowPlaying: baseQueueItem, upcoming: [] });
    expect(screen.getAllByText(/Whoosh/)).toHaveLength(1);
    expect(screen.getByRole("list", { name: "Over the current item" })).toHaveTextContent("Whoosh");
  });

  it("offers nothing to add without the right to change the queue", () => {
    renderQueue({ played: [], nowPlaying: null, upcoming: [fakeJingleBlock({ title: "Ident" })] }, true);
    expect(screen.getByText("Ident")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Add (jingle|TTS)/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Actions" })).not.toBeInTheDocument();
  });
});
