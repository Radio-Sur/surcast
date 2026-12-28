import { fireEvent } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { EditSongDialog } from "@/components/edit-song-dialog";
import { render, screen, userEvent } from "@/test/test-utils";

describe("EditSongDialog", () => {
  const fields = {
    title: "Test Song",
    artist: "Test Artist",
    album: "Test Album",
    valid_from: null,
    valid_until: null,
  };
  const song = { ...fields, id: "1", artists: ["Test Artist"], artists_source: "text" as const };

  it("renders when song is provided", () => {
    render(<EditSongDialog song={song} hasCover={false} isPending={false} onSave={vi.fn()} onClose={vi.fn()} />);
    expect(screen.getByRole("heading", { name: /edit song/i })).toBeInTheDocument();
  });

  it("does not render when song is null", () => {
    render(<EditSongDialog song={null} hasCover={false} isPending={false} onSave={vi.fn()} onClose={vi.fn()} />);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("displays song data in fields", () => {
    render(<EditSongDialog song={song} hasCover={false} isPending={false} onSave={vi.fn()} onClose={vi.fn()} />);
    expect(screen.getByDisplayValue("Test Song")).toBeInTheDocument();
    expect(screen.getByDisplayValue("Test Artist")).toBeInTheDocument();
    expect(screen.getByDisplayValue("Test Album")).toBeInTheDocument();
  });

  it("calls onSave with updated data", async () => {
    const onSave = vi.fn();
    const user = userEvent.setup();
    render(<EditSongDialog song={song} hasCover={false} isPending={false} onSave={onSave} onClose={vi.fn()} />);
    await user.click(screen.getByRole("button", { name: /save/i }));
    expect(onSave).toHaveBeenCalledWith("1", fields, false);
  });

  it("saves the dates, unless the last is before the first", async () => {
    const onSave = vi.fn();
    const user = userEvent.setup();
    render(
      <EditSongDialog
        song={{ ...song, valid_from: "2026-12-01" }}
        hasCover={false}
        isPending={false}
        onSave={onSave}
        onClose={vi.fn()}
      />,
    );
    expect(screen.getByLabelText("Valid from")).toHaveValue("2026-12-01");
    const until = screen.getByLabelText("Valid until");
    fireEvent.change(until, { target: { value: "2026-11-30" } });
    expect(screen.getByText("The last day is before the first")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    fireEvent.change(until, { target: { value: "2026-12-26" } });
    fireEvent.change(screen.getByLabelText("Valid from"), { target: { value: "" } });
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(onSave).toHaveBeenCalledWith("1", { ...fields, valid_from: null, valid_until: "2026-12-26" }, false);
  });

  it("writes to the file only when asked to, each time anew", async () => {
    const onSave = vi.fn();
    const user = userEvent.setup();
    const props = { hasCover: false, isPending: false, onSave, onClose: vi.fn() };
    const { rerender } = render(<EditSongDialog song={song} {...props} />);
    await user.click(screen.getByRole("checkbox", { name: "Also write to the file" }));
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(onSave).toHaveBeenLastCalledWith("1", fields, true);

    rerender(<EditSongDialog song={{ ...song, id: "2" }} {...props} />);
    expect(screen.getByRole("checkbox", { name: "Also write to the file" })).not.toBeChecked();
  });

  it("keeps what was typed when the cover changes", async () => {
    const user = userEvent.setup();
    const props = { song, isPending: false, onSave: vi.fn(), onClose: vi.fn() };
    const { rerender } = render(<EditSongDialog hasCover={false} {...props} />);
    await user.type(screen.getByLabelText("Title"), " 2");
    rerender(<EditSongDialog hasCover={true} {...props} />);
    expect(screen.getByLabelText("Title")).toHaveValue("Test Song 2");
    expect(screen.getByRole("button", { name: "Remove cover" })).toBeInTheDocument();
  });
});
