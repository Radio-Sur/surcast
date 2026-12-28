import { fireEvent } from "@testing-library/react";
import { http } from "msw";
import { beforeEach, describe, expect, it } from "vitest";
import { fakeLiveStatus, fakeStreamer } from "@/mocks/data";
import { seedStreamers } from "@/mocks/handlers/live";
import { server } from "@/mocks/server";
import { LiveTab } from "@/pages/stations/live-tab";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";

let sent: unknown[];

beforeEach(() => {
  setupAuth();
  sent = [];
  const record = async ({ request }: { request: Request }) => {
    sent.push(await request.clone().json());
    // Falls through to the stateful handlers.
  };
  server.use(
    http.put("/api/stations/s1/live/settings", record),
    http.post("/api/stations/s1/streamers", record),
    http.put("/api/stations/s1/streamers/:streamerId", record),
  );
});

const saved = {
  enabled: false,
  buffer_ms: 1000,
  transition_before: true,
  transition_before_ms: 3000,
  transition_after: true,
  transition_after_ms: 3000,
  record: false,
  record_format: "mp3",
  record_bitrate_kbps: 192,
  dj_jingles: true,
};

async function openEditor() {
  render(<LiveTab stationId="s1" live={null} />);
  return userEvent.setup();
}

const settingsSave = () => screen.getByRole("button", { name: "Save" });

describe("LiveTab settings", () => {
  it("switches live input without saving unfinished settings", async () => {
    const user = await openEditor();
    fireEvent.change(await screen.findByLabelText("Buffer (s)"), { target: { value: "2.5" } });
    await user.click(screen.getByRole("switch", { name: "Allow DJs to go live" }));
    await waitFor(() => expect(sent).toEqual([{ ...saved, enabled: true }]));
    expect(screen.getByLabelText("Buffer (s)")).toHaveValue(2.5);

    await waitFor(() => expect(settingsSave()).toBeEnabled());
    await user.click(settingsSave());
    await waitFor(() => expect(sent[1]).toEqual({ ...saved, enabled: true, buffer_ms: 2500 }));
    await waitFor(() => expect(settingsSave()).toBeDisabled());
  });

  it("sends milliseconds, checks ranges and forgets the length of a transition that is off", async () => {
    const user = await openEditor();
    const before = (await screen.findAllByLabelText("Length (s)"))[0];
    expect(screen.getByText("The DJ will be heard about 4 s after connecting.")).toBeInTheDocument();
    fireEvent.change(before, { target: { value: "99" } });
    expect(screen.getByText("Enter a number from 0.5 to 30.")).toBeInTheDocument();
    expect(settingsSave()).toBeDisabled();

    await user.click(screen.getByRole("switch", { name: "Transition into the show" }));
    expect(screen.getByText("The DJ will be heard about 1 s after connecting.")).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("Length (s)"), { target: { value: "4.5" } });

    await user.click(screen.getByRole("switch", { name: "Record shows" }));
    await user.click(await screen.findByRole("combobox", { name: "Format" }));
    await user.click(await screen.findByRole("option", { name: "Ogg Opus" }));
    await user.click(settingsSave());
    await waitFor(() =>
      expect(sent).toEqual([
        {
          ...saved,
          transition_before: false,
          transition_before_ms: 3000,
          transition_after_ms: 4500,
          record: true,
          record_format: "opus",
        },
      ]),
    );
  });

  it("gives the connection details to copy", async () => {
    await openEditor();
    expect(within(await screen.findByRole("group", { name: "Host" })).getByText("localhost")).toBeInTheDocument();
    expect(within(screen.getByRole("group", { name: "Port" })).getByText("8005")).toBeInTheDocument();
    expect(within(screen.getByRole("group", { name: "Mount point" })).getByText("/test-station")).toBeInTheDocument();
    const link = `${window.location.origin}/dj?station=test-station`;
    expect(within(screen.getByRole("group", { name: "Link for DJs" })).getByText(link)).toBeInTheDocument();
  });

  it("turns the jingle buttons of DJs off", async () => {
    const user = await openEditor();
    const jingles = await screen.findByRole("switch", { name: "Jingle buttons for DJs" });
    expect(jingles).toBeChecked();
    await user.click(jingles);
    await user.click(settingsSave());
    await waitFor(() => expect(sent).toEqual([{ ...saved, dj_jingles: false }]));
  });
});

describe("LiveTab DJ accounts", () => {
  it("creates a DJ with hours that cross midnight", async () => {
    const user = await openEditor();
    await user.click(await screen.findByRole("button", { name: "Add DJ" }));
    const dialog = await screen.findByRole("dialog");
    const save = within(dialog).getByRole("button", { name: "Save" });
    fireEvent.change(within(dialog).getByLabelText(/^Username/), { target: { value: "nova" } });
    expect(save).toBeDisabled();
    fireEvent.change(within(dialog).getByLabelText(/^Password/), { target: { value: "secret-pass" } });
    expect(save).toBeEnabled();

    await user.click(within(dialog).getByRole("switch", { name: "Only at set hours" }));
    expect(save).toBeDisabled();
    const sunday = within(dialog).getByRole("group", { name: "Sunday" });
    await user.click(within(dialog).getByRole("button", { name: "Add hours: Sunday" }));
    expect(within(sunday).queryByText("Ends on the next day")).not.toBeInTheDocument();
    fireEvent.change(within(sunday).getByLabelText("From"), { target: { value: "22:00" } });
    fireEvent.change(within(sunday).getByLabelText("To"), { target: { value: "22:00" } });
    expect(within(sunday).getByText("The times must differ.")).toBeInTheDocument();
    expect(save).toBeDisabled();
    fireEvent.change(within(sunday).getByLabelText("To"), { target: { value: "02:00" } });
    expect(within(sunday).getByText("Ends on the next day")).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "Add hours: Monday" }));
    await user.click(save);

    expect(await screen.findByRole("listitem", { name: "nova" })).toBeInTheDocument();
    expect(sent).toEqual([
      {
        username: "nova",
        password: "secret-pass",
        display_name: "",
        comments: "",
        is_active: true,
        enforce_schedule: true,
        schedule: [
          { day_of_week: 0, start_time: "18:00", end_time: "20:00" },
          { day_of_week: 6, start_time: "22:00", end_time: "02:00" },
        ],
        record_clean: true,
        tracklist: false,
      },
    ]);
  });

  it("edits and deactivates an account without touching its password", async () => {
    const schedule = [{ day_of_week: 4, start_time: "23:00", end_time: "01:00" }];
    seedStreamers(fakeStreamer({ id: "d1", username: "nova", display_name: "DJ Nova", schedule }));
    render(<LiveTab stationId="s1" live={fakeLiveStatus({ streamer_id: "d1" })} />);
    const user = userEvent.setup();
    const row = await screen.findByRole("listitem", { name: "DJ Nova" });
    expect(within(row).getByText("LIVE")).toBeInTheDocument();
    await user.click(within(row).getByRole("switch", { name: "Account active: DJ Nova" }));
    const unchanged = {
      username: "nova",
      comments: "",
      enforce_schedule: false,
      schedule,
      record_clean: true,
      tracklist: false,
    };
    await waitFor(() => expect(sent).toEqual([{ ...unchanged, display_name: "DJ Nova", is_active: false }]));

    await waitFor(() => expect(within(row).getByRole("switch")).toBeEnabled());
    await user.click(within(row).getByRole("button", { name: "Actions" }));
    await user.click(screen.getByRole("menuitem", { name: "Edit" }));
    fireEvent.change(await screen.findByLabelText("Name on air"), { target: { value: "Nova" } });
    expect(screen.getByText(/A new password disconnects a running show\./)).toBeInTheDocument();
    await user.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(sent[1]).toEqual({ ...unchanged, display_name: "Nova", is_active: false }));
  });

  it("keeps how the shows of a DJ are recorded, and changes it in the dialog", async () => {
    seedStreamers(fakeStreamer({ id: "d1", display_name: "DJ Nova", record_clean: false, tracklist: true }));
    const user = await openEditor();
    const row = await screen.findByRole("listitem", { name: "DJ Nova" });
    await user.click(within(row).getByRole("switch", { name: "Account active: DJ Nova" }));
    await waitFor(() => expect(sent).toHaveLength(1));
    expect(sent[0]).toMatchObject({ is_active: false, record_clean: false, tracklist: true });

    await waitFor(() => expect(within(row).getByRole("switch")).toBeEnabled());
    await user.click(within(row).getByRole("button", { name: "Actions" }));
    await user.click(screen.getByRole("menuitem", { name: "Edit" }));
    const dialog = await screen.findByRole("dialog");
    const clean = within(dialog).getByRole("switch", { name: "Record without jingles" });
    const titles = within(dialog).getByRole("switch", { name: "Keep a list of the titles played" });
    expect(clean).not.toBeChecked();
    expect(titles).toBeChecked();
    expect(clean).toHaveAccessibleDescription(/turned on in the show settings of the station/);
    expect(titles).toHaveAccessibleDescription(/DJ software that sends titles/);
    await user.click(clean);
    await user.click(titles);
    await user.click(within(dialog).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(sent).toHaveLength(2));
    expect(sent[1]).toMatchObject({ record_clean: true, tracklist: false });
  });
});
