import { describe, expect, it, vi } from "vitest";
import { JingleDeck } from "@/components/jingle-deck";
import { render, screen, userEvent, waitFor, within } from "@/test/test-utils";
import type { DeckSet } from "@/types/jingles";

const sets: DeckSet[] = [
  {
    id: "a",
    name: "Idents",
    jingles: [
      { id: "j1", name: "Morning", duration_ms: 64_600 },
      { id: "j2", name: "Evening", duration_ms: 5_000 },
    ],
  },
  { id: "b", name: "Effects", jingles: [{ id: "j3", name: "Applause", duration_ms: 300 }] },
];

const button = (name: RegExp) => screen.getByRole("button", { name });
const running = () => screen.queryAllByRole("button", { pressed: true }).map((element) => element.textContent);

function open(props: Partial<React.ComponentProps<typeof JingleDeck>> = {}) {
  const onPlay = vi.fn((_: string) => Promise.resolve());
  const onStop = vi.fn(() => Promise.resolve());
  render(<JingleDeck sets={sets} onPlay={onPlay} onStop={onStop} {...props} />);
  return { onPlay, onStop, user: userEvent.setup() };
}

describe("JingleDeck", () => {
  it("groups the jingles by set and shows their lengths", () => {
    open();
    const idents = screen.getByRole("group", { name: "Idents" });
    expect(within(idents).getAllByRole("button")).toHaveLength(2);
    expect(within(idents).getByRole("button", { name: "Morning 1:05" })).toBeInTheDocument();
    expect(within(screen.getByRole("group", { name: "Effects" })).getByText("0:01")).toBeInTheDocument();
    expect(screen.getByText(/A DJ hears it only on the stream/)).toBeInTheDocument();
  });

  it("marks the last one pressed until it is stopped", async () => {
    const { user, onPlay, onStop } = open();
    await user.click(button(/^Morning/));
    expect(running()).toEqual(["Morning 1:05"]);
    await user.click(button(/^Evening/));
    expect(running()).toEqual(["Evening 0:05"]);
    expect(onPlay.mock.calls).toEqual([["j1"], ["j2"]]);

    await user.click(button(/^Stop jingle$/));
    expect(onStop).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(running()).toEqual([]));
  });

  it("forgets a jingle once it is over, or when it did not start", async () => {
    const onPlay = vi.fn((id: string) => (id === "j2" ? Promise.reject(new Error("refused")) : Promise.resolve()));
    const { user } = open({ onPlay });
    await user.click(button(/^Applause/));
    expect(onPlay).toHaveBeenCalledWith("j3");
    await waitFor(() => expect(running()).toEqual([]));

    await user.click(button(/^Evening/));
    expect(onPlay).toHaveBeenCalledWith("j2");
    await waitFor(() => expect(running()).toEqual([]));
  });

  it("can be used with the keyboard", async () => {
    const { user, onPlay, onStop } = open();
    await user.tab();
    expect(button(/^Stop jingle$/)).toHaveFocus();
    await user.tab();
    await user.keyboard("{Enter}");
    expect(onPlay).toHaveBeenCalledWith("j1");
    // Not started here, but perhaps by somebody else.
    await user.tab({ shift: true });
    await user.keyboard(" ");
    expect(onStop).toHaveBeenCalledTimes(1);
  });

  it("does nothing while it is disabled", async () => {
    const { user, onPlay } = open({ disabled: true });
    for (const element of screen.getAllByRole("button")) expect(element).toBeDisabled();
    await user.tab();
    await user.keyboard("{Enter}");
    expect(onPlay).not.toHaveBeenCalled();
  });

  it("says when there is nothing to play", () => {
    open({ sets: [] });
    expect(screen.getByText("There are no jingles to play yet.")).toBeInTheDocument();
    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });
});
