import { fireEvent } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it } from "vitest";
import { fakeStation } from "@/mocks/data";
import { seedMasterMe } from "@/mocks/handlers/master-me";
import { seedStereoTool } from "@/mocks/handlers/stereo-tool";
import { server } from "@/mocks/server";
import { MasterMeCard } from "@/pages/stations/master-me-card";
import { StereoToolCard } from "@/pages/stations/stereo-tool-card";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { MasterMeMeters, MasterMeSettings } from "@/types/master-me";

const evened = fakeStation({ id: "s1", loudness_enabled: true, loudness_target: -18 });
const toggle = () => screen.findByRole("switch", { name: "Master the sound with master_me" });
const save = () => screen.getByRole("button", { name: "Save" });

/** What is saved from now on. */
function record() {
  const sent: MasterMeSettings[] = [];
  server.use(
    http.put("/api/stations/s1/master-me", async ({ request }) => {
      sent.push((await request.clone().json()) as MasterMeSettings);
    }),
  );
  return sent;
}

const chooseMode = (name: "Easy" | "Expert") => userEvent.click(screen.getByRole("button", { name }));

const METERS: MasterMeMeters = {
  peak_in: [-3.2, -9],
  peak_out: [-1, -7.5],
  gate: 0,
  leveler_brake: 40,
  kneecomp: [0, 0],
  mscomp: [
    [-0.5, 0],
    [-1, 0],
    [-1.5, 0],
    [-4.2, -0.3],
    [-2, 0],
    [-1, 0],
    [0, -30],
    [0, 0],
  ],
  limiter: -1.4,
  brickwall: 0,
};

async function choosePreset(name: string) {
  await userEvent.click(screen.getByRole("combobox", { name: "Preset" }));
  await userEvent.click(await screen.findByRole("option", { name }));
}

beforeEach(() => {
  localStorage.clear();
  setupAuth();
});

describe("MasterMeCard", () => {
  it("saves the preset, and only what differs from it", async () => {
    const sent = record();
    render(<MasterMeCard station={evened} />);
    await userEvent.click(await toggle());
    await chooseMode("Expert");
    expect(screen.getByText("Loudness: -18 LUFS, as set in “Even loudness”")).toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Leveler" }));
    fireEvent.change(await screen.findByRole("slider", { name: "Speed" }), { target: { value: 35 } });
    await choosePreset("Speech");
    // Another preset starts from its own values.
    const speed = screen.getByRole("slider", { name: "Speed" });
    expect(speed).toHaveValue("50");
    expect(screen.queryByRole("button", { name: "Back to the preset" })).not.toBeInTheDocument();
    fireEvent.change(speed, { target: { value: 60 } });

    await userEvent.click(screen.getByRole("button", { name: "Noise gate Off" }));
    // The gate comes before the leveler, which is open, too.
    await waitFor(() => expect(screen.getAllByRole("switch", { name: "On" })).toHaveLength(2));
    await userEvent.click(screen.getAllByRole("switch", { name: "On" })[0]);
    await userEvent.click(save());
    await waitFor(() => expect(sent).toHaveLength(1));
    expect(sent[0]).toEqual({
      enabled: true,
      preset: "speech_general",
      settings: { leveler_speed: 60, gate_bypass: 0 },
    });
    await waitFor(() => expect(save()).toBeDisabled());

    await userEvent.click(screen.getByRole("button", { name: "Back to the preset" }));
    expect(speed).toHaveValue("50");
    expect(save()).toBeEnabled();
  });

  it("shows the steps only to experts, and remembers who is one", async () => {
    seedMasterMe({ settings: { leveler_speed: 35, eq_bypass: 1 } });
    const { unmount } = render(<MasterMeCard station={evened} />);
    // The preset alone does not tell what is heard.
    expect(await screen.findByText("2 settings were changed in expert mode.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Leveler/ })).not.toBeInTheDocument();

    await chooseMode("Expert");
    expect(screen.getByRole("button", { name: "Leveler 1 change" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Equalizer Off 1 change" })).toBeInTheDocument();
    unmount();
    render(<MasterMeCard station={evened} />);
    await userEvent.click(await screen.findByRole("button", { name: "Open all" }));
    expect(await screen.findAllByRole("button", { expanded: true })).toHaveLength(5);
    await userEvent.click(screen.getByRole("button", { name: "Close all" }));
    expect(screen.queryByRole("button", { expanded: true })).not.toBeInTheDocument();

    await chooseMode("Easy");
    await userEvent.click(screen.getByRole("button", { name: "Back to the preset" }));
    expect(screen.queryByText(/changed in expert mode/)).not.toBeInTheDocument();
    expect(save()).toBeEnabled();
  });

  it("takes exact values, which the slider cannot be moved to", async () => {
    const sent = record();
    render(<MasterMeCard station={evened} />);
    await toggle();
    await chooseMode("Expert");
    await userEvent.click(screen.getByRole("button", { name: "Equalizer" }));
    const centre = await screen.findByRole("spinbutton", { name: "Centre of the widening" });
    await userEvent.clear(centre);
    expect(save()).toBeDisabled();
    await userEvent.type(centre, "1234");
    expect(screen.getByRole("slider", { name: "Centre of the widening" })).toHaveAttribute(
      "aria-valuetext",
      "1,234 Hz",
    );
    await userEvent.click(save());
    await waitFor(() => expect(sent[0].settings).toEqual({ eq_side_freq: 1234 }));

    // What is out of range becomes the nearest value, and shows that afterwards.
    await userEvent.clear(centre);
    await userEvent.type(centre, "90000");
    expect(centre).toHaveValue(90000);
    await userEvent.tab();
    expect(centre).toHaveValue(5000);
  });

  it("shows experts what every step does", async () => {
    seedMasterMe({
      enabled: true,
      state: "running",
      levels: { input: -26.4, output: -18, gain: 8.2 },
      meters: METERS,
      settings: { mscomp_low_crossover: 100 },
    });
    render(<MasterMeCard station={evened} />);
    await toggle();
    await chooseMode("Expert");
    expect(screen.getByText("Gain +8.2 dB")).toBeInTheDocument();
    expect(screen.getByText("Peak -3.2 dB")).toBeInTheDocument();
    expect(screen.getByText("Turns down by 30.0 dB")).toBeInTheDocument();
    // The gate is off in the preset.
    expect(within(screen.getByRole("button", { name: "Noise gate Off" })).queryByText(/dB/)).not.toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Open all" }));
    const meter = (name: string) => screen.getByRole("meter", { name });
    expect(await screen.findByRole("meter", { name: "Leveler: Rests" })).toHaveAttribute("aria-valuetext", "40 %");
    expect(meter("Input: Peak, right")).toHaveAttribute("aria-valuetext", "-9.0 dB");
    expect(meter("Middle, below 100 Hz")).toHaveAttribute("aria-valuetext", "-0.5 dB");
    expect(meter("Middle, 430 to 890 Hz")).toHaveAttribute("aria-valuetext", "-4.2 dB");
    // The bar ends where the scale does.
    expect(meter("Sides, 3,900 to 8,000 Hz")).toHaveAttribute("aria-valuenow", "-12");
    expect(meter("Sides, above 8,000 Hz")).toHaveAttribute("aria-valuetext", "0.0 dB");
  });

  it("has a loudness of its own without even loudness", async () => {
    const sent = record();
    seedMasterMe({ preset: "youtube" });
    render(<MasterMeCard station={fakeStation({ id: "s1", loudness_enabled: false })} />);
    const loudness = await screen.findByRole("slider", { name: "Loudness" });
    expect(loudness).toHaveValue("-14");
    fireEvent.change(loudness, { target: { value: -20 } });
    await userEvent.click(save());
    await waitFor(() => expect(sent[0]).toMatchObject({ settings: { target: -20 } }));
  });

  it("tells what is heard, and explains a failure", async () => {
    seedMasterMe({
      enabled: true,
      state: "running",
      levels: { input: -26.4, output: -18, gain: 8.2 },
    });
    const { unmount } = render(<MasterMeCard station={evened} />);
    expect(await screen.findByText("Listeners hear the mastered sound")).toBeInTheDocument();
    expect(screen.getByText("-26.4 → -18.0 LUFS, leveler +8.2 dB")).toBeInTheDocument();
    unmount();

    const sent = record();
    seedMasterMe({ state: "bypassed", error: "too_slow: the processor", levels: null });
    render(<MasterMeCard station={evened} />);
    expect(await screen.findByText("This server is too slow for master_me.")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(sent).toHaveLength(1));
  });

  it("keeps the changes when they are refused", async () => {
    server.use(
      http.put("/api/stations/s1/master-me", () =>
        HttpResponse.json({ error: "no", code: "MASTER_ME_SETTINGS_INVALID" }, { status: 400 }),
      ),
    );
    render(<MasterMeCard station={evened} />);
    await userEvent.click(await toggle());
    await userEvent.click(save());
    expect(await screen.findByText(/master_me has no such preset or setting/)).toBeInTheDocument();
    expect(await toggle()).toBeChecked();
    expect(save()).toBeEnabled();
  });

  it("is turned off by Stereo Tool", async () => {
    seedMasterMe({ enabled: true });
    seedStereoTool({ software: { installed: true } });
    server.use(http.put("/api/stations/s1/stereo-tool", () => seedMasterMe({ enabled: false })));
    render(
      <>
        <MasterMeCard station={evened} />
        <StereoToolCard stationId="s1" />
      </>,
    );
    expect(await toggle()).toBeChecked();
    await userEvent.click(await screen.findByRole("switch", { name: "Process the sound with Stereo Tool" }));
    await waitFor(async () => expect(await toggle()).not.toBeChecked());
    expect(save()).toBeDisabled();
  });
});
