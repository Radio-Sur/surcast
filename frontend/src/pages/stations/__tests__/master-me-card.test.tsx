import { fireEvent } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it } from "vitest";
import { fakeStation } from "@/mocks/data";
import { seedMasterMe } from "@/mocks/handlers/master-me";
import { seedStereoTool } from "@/mocks/handlers/stereo-tool";
import { server } from "@/mocks/server";
import { MasterMeCard } from "@/pages/stations/master-me-card";
import { StereoToolCard } from "@/pages/stations/stereo-tool-card";
import { render, screen, setupAuth, userEvent, waitFor } from "@/test/test-utils";
import type { MasterMeSettings } from "@/types/master-me";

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

async function choosePreset(name: string) {
  await userEvent.click(screen.getByRole("combobox", { name: "Preset" }));
  await userEvent.click(await screen.findByRole("option", { name }));
}

beforeEach(() => setupAuth());

describe("MasterMeCard", () => {
  it("saves the preset, what is mastered, and only what differs from the preset", async () => {
    const sent = record();
    render(<MasterMeCard station={evened} />);
    await userEvent.click(await toggle());
    expect(screen.getByText("Loudness: -18 LUFS, as set in “Even loudness”")).toBeInTheDocument();
    expect(screen.getByRole("radio", { name: /^Only what/ })).toBeChecked();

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
    await userEvent.click(screen.getByRole("radio", { name: "The whole program" }));
    await userEvent.click(save());
    await waitFor(() => expect(sent).toHaveLength(1));
    expect(sent[0]).toEqual({
      enabled: true,
      preset: "speech_general",
      settings: { leveler_speed: 60, gate_bypass: 0 },
      scope: "all",
    });
    await waitFor(() => expect(save()).toBeDisabled());

    await userEvent.click(screen.getByRole("button", { name: "Back to the preset" }));
    expect(speed).toHaveValue("50");
    expect(save()).toBeEnabled();
  });

  it("has a loudness of its own and one scope without even loudness", async () => {
    const sent = record();
    seedMasterMe({ preset: "youtube" });
    render(<MasterMeCard station={fakeStation({ id: "s1", loudness_enabled: false })} />);
    const loudness = await screen.findByRole("slider", { name: "Loudness" });
    expect(loudness).toHaveValue("-14");
    expect(screen.getByRole("radio", { name: "The whole program" })).toBeChecked();
    expect(screen.getByRole("radio", { name: /^Only what/ })).toBeDisabled();
    fireEvent.change(loudness, { target: { value: -20 } });
    await userEvent.click(save());
    // The scope is kept for the time when even loudness is on again.
    await waitFor(() => expect(sent[0]).toMatchObject({ settings: { target: -20 }, scope: "unmeasured" }));
  });

  it("tells what is heard, and explains a failure", async () => {
    seedMasterMe({
      enabled: true,
      state: "running",
      is_heard: true,
      levels: { input: -26.4, output: -18, gain: 8.2 },
    });
    const { unmount } = render(<MasterMeCard station={evened} />);
    expect(await screen.findByText("Listeners hear the mastered sound")).toBeInTheDocument();
    expect(screen.getByText("-26.4 → -18.0 LUFS, leveler +8.2 dB")).toBeInTheDocument();
    unmount();

    seedMasterMe({ is_heard: false });
    const waiting = render(<MasterMeCard station={evened} />);
    expect(await screen.findByText(/^Ready\. The song on air was measured/)).toBeInTheDocument();
    waiting.unmount();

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
