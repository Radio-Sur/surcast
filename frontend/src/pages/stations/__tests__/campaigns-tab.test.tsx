import { configure, fireEvent } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { fakeSpot, seedAdBreak, seedCampaign, seedReport } from "@/mocks/handlers/campaigns";
import { seedJingleSet } from "@/mocks/handlers/jingles";
import { seedTtsTemplate } from "@/mocks/handlers/tts";
import { server } from "@/mocks/server";
import { CampaignsTab } from "@/pages/stations/campaigns-tab";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { AdBreakSettings, CampaignSettings } from "@/types/campaigns";

configure({ asyncUtilTimeout: 5000 });

type User = ReturnType<typeof userEvent.setup>;

beforeEach(async () => {
  await i18n.changeLanguage("en");
  setupAuth();
});

afterEach(() => vi.restoreAllMocks());

function open({ canEdit = true, canReport = false } = {}) {
  render(<CampaignsTab stationId="s1" canEdit={canEdit} canReport={canReport} />);
  return userEvent.setup();
}

/** Remembers the bodies sent to an address and lets the usual answer through. */
function record<T>(method: "post" | "put", path: string) {
  const bodies: T[] = [];
  server.use(
    http[method](path, async ({ request }) => {
      bodies.push((await request.clone().json()) as T);
    }),
  );
  return bodies;
}

async function openMenu(user: User, item: HTMLElement, action: string) {
  await user.click(within(item).getAllByRole("button", { name: "Actions" })[0]);
  await user.click(await screen.findByRole("menuitem", { name: action }));
}

const change = (label: string | RegExp, value: string) =>
  fireEvent.change(screen.getByLabelText(label), { target: { value } });

describe("campaigns", () => {
  it("creates a campaign and opens it for its spots", async () => {
    const saved = record<CampaignSettings>("post", "/api/stations/s1/campaigns");
    const user = open();
    expect(await screen.findByText("There are no campaigns yet.")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Add campaign" }));
    const save = screen.getByRole("button", { name: "Save" });
    expect(save).toBeDisabled();
    await user.type(screen.getByRole("textbox", { name: /Name/ }), " Spring ");
    await user.type(screen.getByRole("textbox", { name: /Advertiser/ }), "Acme");
    change(/First day/, "2027-03-10");
    change(/Last day/, "2027-03-09");
    expect(screen.getByText("Must not be earlier than the first day")).toBeInTheDocument();
    expect(save).toBeDisabled();
    change(/Last day/, "2027-03-31");
    change(/Plays per day/, "0");
    expect(save).toBeDisabled();
    change(/Plays per day/, "12");
    change(/Plays in total/, "100");
    change("From", "06:00");
    expect(save).toBeDisabled();
    change("To", "20:00");
    await user.click(save);

    const item = await screen.findByRole("listitem", { name: "Spring" });
    expect(saved).toEqual([
      {
        name: "Spring",
        advertiser: "Acme",
        enabled: true,
        starts_on: "2027-03-10",
        ends_on: "2027-03-31",
        plays_per_day: 12,
        total_plays: 100,
        days: [],
        window_start: "06:00:00",
        window_end: "20:00:00",
      },
    ]);
    expect(within(item).getByText(/There are no spots yet/)).toBeInTheDocument();
    expect(await screen.findByText(/No ad break is switched on/)).toBeInTheDocument();

    await user.upload(within(item).getByLabelText("Add files", { selector: "input" }), new File(["x"], "sale.mp3"));
    expect(await within(item).findByRole("listitem", { name: "Uploaded Spot" })).toBeInTheDocument();
  });

  it("shows the state and today's progress, and pauses without changing anything else", async () => {
    seedAdBreak({ station_id: "s1" });
    seedCampaign({
      station_id: "s1",
      name: "Spring",
      advertiser: "Acme",
      days: [0, 1, 2, 3, 4],
      today: { planned: 8, aired: 3 },
      aired_total: 1200,
      spots: [fakeSpot()],
    });
    const saved = record<CampaignSettings>("put", "/api/stations/s1/campaigns/:id");
    const user = open();
    const item = await screen.findByRole("listitem", { name: "Spring" });
    expect(within(item).getByText("Running")).toBeInTheDocument();
    expect(within(item).getByText("Today: 3 of 8 · Aired so far: 1,200")).toBeInTheDocument();
    expect(within(item).getByText(/8 plays a day · on weekdays/)).toBeInTheDocument();
    expect(screen.queryByText(/No ad break is switched on/)).not.toBeInTheDocument();

    await user.click(within(item).getByRole("switch", { name: "Campaign on: Spring" }));
    expect(await within(item).findByText("Paused")).toBeInTheDocument();
    expect(saved[0]).toEqual({
      name: "Spring",
      advertiser: "Acme",
      enabled: false,
      starts_on: "2026-01-01",
      ends_on: "2026-12-31",
      plays_per_day: 8,
      total_plays: null,
      days: [0, 1, 2, 3, 4],
      window_start: null,
      window_end: null,
    });
  });

  it("plays, weights, switches off and deletes spots", async () => {
    seedCampaign({ station_id: "s1", name: "Spring", spots: [fakeSpot({ id: "a", name: "Sale" })] });
    const user = open();
    const spot = await screen.findByRole("listitem", { name: "Sale" });
    await user.click(within(spot).getByRole("button", { name: "Listen: Sale" }));
    expect(spot.querySelector("audio")?.getAttribute("src")).toMatch(
      /^\/api\/stations\/s1\/campaigns\/campaign-\d+\/spots\/a\/file\?token=/,
    );

    await openMenu(user, spot, "Edit");
    change("Weight", "101");
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    change("Weight", "3");
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(await within(spot).findByText(/weight 3/)).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

    await user.click(within(spot).getByRole("switch", { name: "Use the spot: Sale" }));
    expect(await screen.findByText("No spot is switched on, so nothing plays.")).toBeInTheDocument();
    await openMenu(user, spot, "Delete");
    await user.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(screen.queryByRole("listitem", { name: "Sale" })).not.toBeInTheDocument());
  });
});

describe("ad breaks", () => {
  it("adds a break in intervals and changes it to set times", async () => {
    seedJingleSet({ id: "set", station_id: "s1", name: "Ad idents" });
    const added = record<AdBreakSettings>("post", "/api/stations/s1/ad-breaks");
    const changed = record<AdBreakSettings>("put", "/api/stations/s1/ad-breaks/:id");
    const user = open();
    expect(await screen.findByText("No ad breaks yet.")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Add ad break" }));
    change("How often, in minutes", "20");
    await user.click(await screen.findByRole("combobox", { name: /Opening jingle/ }));
    await user.click(await screen.findByRole("option", { name: "Ad idents" }));
    await user.click(screen.getByRole("button", { name: "Save" }));
    const item = await screen.findByRole("listitem", { name: "Ad break" });
    expect(within(item).getByText("Every 20 minutes")).toBeInTheDocument();
    expect(within(item).getByText("up to 2:00 · opening: Ad idents")).toBeInTheDocument();
    expect(within(item).queryByText(/speech/)).not.toBeInTheDocument();
    const jingles = { opening_set_id: "set", closing_set_id: null };
    const speech = { opening_template_id: null, closing_template_id: null };
    const settings = { name: "", enabled: true, days: [], max_seconds: 120, ...jingles, ...speech };
    expect(added).toEqual([{ ...settings, times: [], every_minutes: 20 }]);

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    await user.click(screen.getByRole("button", { name: "Edit ad break: Ad break" }));
    // There are no templates.
    expect(await screen.findByRole("combobox", { name: /Opening jingle/ })).toBeInTheDocument();
    expect(screen.queryByRole("combobox", { name: /speech/ })).not.toBeInTheDocument();
    await user.click(screen.getByRole("combobox", { name: /When/ }));
    await user.click(await screen.findByRole("option", { name: "At set times" }));
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    change("New time", "12:00");
    await user.click(screen.getByRole("button", { name: "Add time" }));
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText("At 12:00")).toBeInTheDocument();
    expect(changed).toEqual([{ ...settings, times: ["12:00:00"], every_minutes: null }]);
  });

  it("puts speech between the jingles and the spots, and takes it out again", async () => {
    seedJingleSet({ id: "set", station_id: "s1", name: "Ad idents" });
    seedJingleSet({ id: "outro", station_id: "s1", name: "Outros" });
    seedTtsTemplate({ id: "ads", name: "Advertising" });
    seedTtsTemplate({ id: "back", name: "After the ads" });
    const added = record<AdBreakSettings>("post", "/api/stations/s1/ad-breaks");
    const changed = record<AdBreakSettings>("put", "/api/stations/s1/ad-breaks/:id");
    const user = open();
    const choose = async (field: string, option: string) => {
      await user.click(await screen.findByRole("combobox", { name: new RegExp(field) }));
      await user.click(await screen.findByRole("option", { name: option }));
    };
    await user.click(await screen.findByRole("button", { name: "Add ad break" }));
    await choose("Opening jingle", "Ad idents");
    await choose("Opening speech", "Advertising");
    await choose("Closing speech", "After the ads");
    await choose("Closing jingle", "Outros");
    // Every field shows a different choice, which tells them apart.
    const fields = await screen.findAllByRole("combobox", { name: /(Opening|Closing) (jingle|speech)/ });
    expect(fields.map((field) => field.textContent)).toEqual(["Ad idents", "Advertising", "After the ads", "Outros"]);
    await user.click(screen.getByRole("button", { name: "Save" }));

    expect(
      await screen.findByText(
        "up to 2:00 · opening: Ad idents · opening speech: Advertising · closing speech: After the ads · closing: Outros",
      ),
    ).toBeInTheDocument();
    const all = {
      opening_set_id: "set",
      opening_template_id: "ads",
      closing_template_id: "back",
      closing_set_id: "outro",
    };
    expect(added).toEqual([expect.objectContaining(all)]);

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    await user.click(screen.getByRole("button", { name: "Edit ad break: Ad break" }));
    await choose("Opening speech", "None");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(changed).toEqual([expect.objectContaining({ ...all, opening_template_id: null })]));
  });
});

describe("report", () => {
  const report = {
    campaign_id: "c1",
    name: "Spring",
    advertiser: "Acme",
    deleted: true,
    planned: 16,
    aired: 13,
    missed: 3,
    days: [
      { day: "2026-05-01", planned: 8, aired: 5, missed: 3 },
      { day: "2026-05-02", planned: 8, aired: 8, missed: 0 },
    ],
  };
  const play = {
    id: 1,
    spot_id: "a",
    campaign_name: "Spring",
    advertiser: "Acme",
    spot_name: "Sale",
    started_at: "2026-05-01T10:00:00Z",
    duration_ms: 30_000,
    seconds_heard: 12.5,
    completed: false,
    listeners: 41,
  };

  it("compares plan and plays by day, lists every play and exports what is shown", async () => {
    seedReport({ reports: [report], plays: [play] });
    const exports: Record<string, string>[] = [];
    server.use(
      http.get("/api/stations/s1/campaigns/c1/plays/export", ({ request }) => {
        exports.push(Object.fromEntries(new URL(request.url).searchParams));
        return HttpResponse.text("\ufeffday\r\n");
      }),
    );
    URL.createObjectURL = vi.fn(() => "blob:report");
    URL.revokeObjectURL = vi.fn();
    const files: string[] = [];
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (this: HTMLAnchorElement) {
      files.push(this.download);
    });

    const user = open({ canEdit: false, canReport: true });
    const item = await screen.findByRole("listitem", { name: "Spring" });
    expect(screen.queryByRole("button", { name: "Add campaign" })).not.toBeInTheDocument();
    expect(within(item).getByText("Planned 16 · Aired 13 · Missed 3")).toBeInTheDocument();
    expect(within(item).getByText("Deleted")).toBeInTheDocument();
    change("From", "2026-05-01");
    change("To", "2026-05-02");
    await user.click(await screen.findByRole("button", { name: /Spring/ }));
    const cells = within(screen.getByRole("row", { name: /May 1, 2026/ })).getAllByRole("cell");
    expect(cells.map((cell) => cell.textContent)).toEqual(["May 1, 2026", "8", "5", "3"]);
    await user.click(screen.getByRole("button", { name: "Export CSV" }));
    await waitFor(() => expect(files).toEqual(["ads_days_2026-05-01_2026-05-02.csv"]));

    await user.click(screen.getByRole("button", { name: "Every play" }));
    const row = await screen.findByRole("row", { name: /Sale/ });
    expect(within(row).getByText(/12\.5 of 30 s/)).toBeInTheDocument();
    expect(within(row).getByText("does not count")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Export CSV" }));
    const period = { from: "2026-05-01", to: "2026-05-02" };
    await waitFor(() =>
      expect(exports).toEqual([
        { ...period, rows: "days" },
        { ...period, rows: "plays" },
      ]),
    );
  });

  it("refuses a period that ends before it begins", async () => {
    open({ canEdit: false, canReport: true });
    expect(await screen.findByText("Nothing was planned or played in these days.")).toBeInTheDocument();
    change("To", "2020-01-01");
    expect(await screen.findByText(/Choose up to 366 days/)).toBeInTheDocument();
  });
});
