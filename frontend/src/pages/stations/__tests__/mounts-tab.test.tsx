import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it } from "vitest";
import { fakeMount } from "@/mocks/data";
import { seedMounts } from "@/mocks/handlers/mounts";
import { server } from "@/mocks/server";
import { MountsTab } from "@/pages/stations/mounts-tab";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";

const main = fakeMount({
  id: "m1",
  path: "/main.mp3",
  is_default: true,
  status: { state: "connected", since: "2026-01-01T10:00:00Z", error: null },
  listeners: 1,
});
const hifi = fakeMount({
  id: "m2",
  path: "/hi fi.flac",
  name: "Hi-Fi",
  format: "flac",
  is_public: true,
  position: 1,
  status: { state: "retrying", since: "2026-01-01T10:00:00Z", error: "unauthorized: HTTP 401" },
});

let sent: { method: string; body: unknown }[];

beforeEach(() => {
  setupAuth();
  sent = [];
  seedMounts(main, hifi);
  const record = async ({ request }: { request: Request }) => {
    sent.push({ method: request.method, body: await request.clone().json() });
    // Falls through to the stateful handlers.
  };
  server.use(
    http.get("/api/config", () => HttpResponse.json({ icecast_public_url: "https://radio.example/" })),
    http.post("/api/stations/s1/mounts", record),
    http.put("/api/stations/s1/mounts/:mountId", record),
  );
});

async function choose(user: ReturnType<typeof userEvent.setup>, label: string, option: string) {
  await user.click(await screen.findByRole("combobox", { name: label }));
  await user.click(await screen.findByRole("option", { name: option }));
}

async function openMenu(user: ReturnType<typeof userEvent.setup>, path: string) {
  const row = await screen.findByRole("listitem", { name: path });
  await user.click(within(row).getByRole("button", { name: "Actions" }));
}

describe("MountsTab", () => {
  it("shows the full address, the sound and what is wrong with a mount", async () => {
    render(<MountsTab stationId="s1" />);
    const healthy = await screen.findByRole("listitem", { name: "/main.mp3" });
    expect(await within(healthy).findByText("https://radio.example/main.mp3")).toBeInTheDocument();
    expect(within(healthy).getByText("MP3 · 128 kbps · 44.1 kHz · Stereo")).toBeInTheDocument();
    expect(within(healthy).getByText("1 listener")).toBeInTheDocument();
    expect(within(healthy).getByText("Default")).toBeInTheDocument();

    const broken = screen.getByRole("listitem", { name: "/hi fi.flac" });
    expect(within(broken).getByText("https://radio.example/hi%20fi.flac")).toBeInTheDocument();
    expect(within(broken).getByText("FLAC · lossless · 44.1 kHz · Stereo")).toBeInTheDocument();
    expect(within(broken).getByText(/^Not connected since/)).toBeInTheDocument();
    expect(within(broken).getByText(/rejected the source password/)).toBeInTheDocument();
  });

  it("offers only what the format supports and sends the chosen sound", async () => {
    render(<MountsTab stationId="s1" />);
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Add mount point" }));
    const path = await screen.findByRole("textbox", { name: "Path" });
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    await user.type(path, "/");
    expect(screen.getByText("Enter the path, e.g. /radio.mp3")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    await user.type(path, "mobile");

    await choose(user, "Bitrate", "320 kbps");
    expect(screen.queryByText(/do not show the titles/)).not.toBeInTheDocument();
    await choose(user, "Format", "FLAC");
    expect(screen.queryByRole("combobox", { name: "Bitrate" })).not.toBeInTheDocument();
    expect(screen.getByText(/do not show the titles/)).toBeInTheDocument();

    // Opus knows neither 320 kbps nor 44.1 kHz.
    await choose(user, "Format", "Ogg Opus");
    expect(screen.getByRole("combobox", { name: "Bitrate" })).toHaveTextContent("256 kbps");
    expect(screen.getByRole("combobox", { name: "Sample rate" })).toHaveTextContent("48 kHz");
    await choose(user, "Channels", "Mono");
    await user.click(screen.getByRole("button", { name: "Save" }));

    expect(await screen.findByRole("listitem", { name: "/mobile" })).toBeInTheDocument();
    expect(sent).toEqual([
      {
        method: "POST",
        body: {
          path: "/mobile",
          name: "",
          format: "opus",
          bitrate_kbps: 256,
          sample_rate: 48000,
          channels: 1,
          enabled: true,
          is_default: false,
          is_public: false,
        },
      },
    ]);
  });

  it("keeps the dialog open when the path is taken", async () => {
    render(<MountsTab stationId="s1" />);
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Add mount point" }));
    await user.type(await screen.findByRole("textbox", { name: "Path" }), "main.mp3");
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText("This mountpoint is already in use.")).toBeInTheDocument();
    expect(screen.getByDisplayValue("main.mp3")).toBeInTheDocument();
  });

  it("never lets the default mount be deleted or disabled, and moves the default elsewhere", async () => {
    render(<MountsTab stationId="s1" />);
    const user = userEvent.setup();
    await openMenu(user, "/main.mp3");
    expect(screen.getByRole("menuitem", { name: "Delete" })).toHaveAttribute("aria-disabled", "true");
    await user.click(screen.getByRole("menuitem", { name: "Edit" }));
    expect(await screen.findByRole("switch", { name: "Default" })).toBeDisabled();
    expect(screen.getByRole("switch", { name: "Enabled" })).toBeDisabled();
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

    await openMenu(user, "/hi fi.flac");
    await user.click(screen.getByRole("menuitem", { name: "Make default" }));
    const hifiRow = screen.getByRole("listitem", { name: "/hi fi.flac" });
    expect(await within(hifiRow).findByText("Default")).toBeInTheDocument();
    expect(sent).toEqual([{ method: "PUT", body: { is_default: true } }]);

    await openMenu(user, "/main.mp3");
    await user.click(screen.getByRole("menuitem", { name: "Delete" }));
    await user.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(screen.queryByRole("listitem", { name: "/main.mp3" })).not.toBeInTheDocument());
  });

  it("enables a mount that becomes the default in the dialog", async () => {
    seedMounts(main, { ...hifi, enabled: false, status: null });
    render(<MountsTab stationId="s1" />);
    const user = userEvent.setup();
    await openMenu(user, "/hi fi.flac");
    expect(screen.getByRole("menuitem", { name: "Make default" })).toHaveAttribute("aria-disabled", "true");
    await user.click(screen.getByRole("menuitem", { name: "Edit" }));
    await user.click(await screen.findByRole("switch", { name: "Default" }));
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(sent).toHaveLength(1));
    expect(sent[0].body).toMatchObject({ path: "/hi fi.flac", is_default: true, enabled: true });
  });
});
