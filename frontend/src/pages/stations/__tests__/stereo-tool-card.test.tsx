import { http } from "msw";
import { describe, expect, it } from "vitest";
import { seedStereoTool } from "@/mocks/handlers/stereo-tool";
import { server } from "@/mocks/server";
import { StereoToolCard } from "@/pages/stations/stereo-tool-card";
import { render, screen, setupAuth, userEvent, waitFor } from "@/test/test-utils";

const installed = { installed: true, version: "11.08" };
const toggle = () => screen.findByRole("switch", { name: "Process the sound with Stereo Tool" });

describe("StereoToolCard", () => {
  it("cannot be turned on without the program", async () => {
    setupAuth();
    render(<StereoToolCard stationId="s1" />);
    expect(await toggle()).toBeDisabled();
    expect(await screen.findByRole("link", { name: "Install Stereo Tool first" })).toHaveAttribute(
      "href",
      "/admin/stereo-tool",
    );
  });

  it("sends others to an administrator, and lets them turn off what is on", async () => {
    setupAuth({ role: "user" });
    seedStereoTool({ station: { enabled: true } });
    render(<StereoToolCard stationId="s1" />);
    expect(await screen.findByText(/Ask an administrator/)).toBeInTheDocument();
    expect(screen.queryByRole("link")).not.toBeInTheDocument();
    await userEvent.click(await toggle());
    await waitFor(async () => expect(await toggle()).not.toBeChecked());
  });

  it("explains a failure and tries again", async () => {
    setupAuth();
    const sent: unknown[] = [];
    server.use(
      http.put("/api/stations/s1/stereo-tool", async ({ request }) => {
        sent.push(await request.clone().json());
      }),
    );
    seedStereoTool({
      software: installed,
      station: { enabled: true, state: "bypassed", error: "ended: out of memory (exit status: 1)", delay_ms: 280 },
    });
    render(<StereoToolCard stationId="s1" />);
    expect(await screen.findByText("Listeners hear the original sound")).toBeInTheDocument();
    expect(screen.getByText("Stereo Tool stopped by itself: out of memory (exit status: 1)")).toBeInTheDocument();
    expect(screen.getByText("Delay: 0.28 s")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("Starting, listeners hear the original sound")).toBeInTheDocument();
    expect(sent).toEqual([{ enabled: true }]);
  });

  it("uploads and removes a preset under its own name", async () => {
    setupAuth();
    seedStereoTool({ software: installed });
    render(<StereoToolCard stationId="s1" />);
    const user = userEvent.setup({ applyAccept: false });
    expect(await screen.findByText("No preset, the default settings are used")).toBeInTheDocument();
    const input = document.querySelector('input[type="file"]') as HTMLInputElement;
    await user.upload(input, new File(["text"], "notes.txt"));
    expect(await screen.findByText("This is not a Stereo Tool preset (.sts).")).toBeInTheDocument();
    await user.upload(input, new File(["[Bass Boost]"], "Głośno & czysto.sts"));
    expect(await screen.findByText("Preset: Głośno & czysto.sts")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Remove preset" }));
    expect(await screen.findByText("No preset, the default settings are used")).toBeInTheDocument();
  });
});
