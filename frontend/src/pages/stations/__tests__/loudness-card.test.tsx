import { fireEvent } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it } from "vitest";
import { useStation } from "@/hooks/use-stations";
import { fakeStation } from "@/mocks/data";
import { server } from "@/mocks/server";
import { LoudnessCard } from "@/pages/stations/loudness-card";
import { render, screen, setupAuth, userEvent, waitFor } from "@/test/test-utils";

let sent: unknown[];

function Page() {
  const { data } = useStation("s1");
  return data ? <LoudnessCard station={data} /> : null;
}

beforeEach(() => {
  setupAuth();
  sent = [];
  let station = fakeStation({ id: "s1", loudness_enabled: false, loudness_target: -16 });
  server.use(
    http.get("/api/stations/s1", () => HttpResponse.json(station)),
    http.put("/api/stations/s1", async ({ request }) => {
      const body = (await request.json()) as Partial<typeof station>;
      sent.push(body);
      station = { ...station, ...body };
      return HttpResponse.json(station);
    }),
  );
});

const save = () => screen.getByRole("button", { name: "Save" });

describe("LoudnessCard", () => {
  it("saves the switch and the target together, and only when they changed", async () => {
    render(<Page />);
    const user = userEvent.setup();
    const enabled = await screen.findByRole("switch", { name: "Play everything equally loud" });
    expect(save()).toBeDisabled();
    expect(screen.queryByRole("slider")).not.toBeInTheDocument();

    await user.click(enabled);
    const target = screen.getByRole("slider", { name: "Loudness: -16 LUFS" });
    expect(target).toHaveAttribute("min", "-30");
    expect(target).toHaveAttribute("max", "-8");
    fireEvent.change(target, { target: { value: "-14.5" } });
    expect(screen.getByRole("slider", { name: "Loudness: -14.5 LUFS" })).toBeInTheDocument();
    await user.click(save());

    await waitFor(() => expect(sent).toEqual([{ loudness_enabled: true, loudness_target: -14.5 }]));
    expect(await screen.findByText("Loudness settings saved")).toBeInTheDocument();
    await waitFor(() => expect(save()).toBeDisabled());
  });

  it("keeps the input when saving fails", async () => {
    server.use(http.put("/api/stations/s1", () => HttpResponse.json({ error: "no" }, { status: 500 })));
    render(<Page />);
    const user = userEvent.setup();
    await user.click(await screen.findByRole("switch", { name: "Play everything equally loud" }));
    await user.click(save());
    expect(await screen.findByRole("alert")).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "Play everything equally loud" })).toBeChecked();
    expect(save()).toBeEnabled();
  });
});
