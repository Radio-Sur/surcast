import { expect, it, vi } from "vitest";
import { AutoDJFormFields } from "@/components/schedule/auto-dj-form-fields";
import { fakeScheduleEvent } from "@/mocks/data";
import { render, screen } from "@/test/test-utils";

it.each([null, false, true])("defaults artist-repeat avoidance off while honoring the saved value %s", (saved) => {
  render(
    <AutoDJFormFields
      program={fakeScheduleEvent({ auto_dj_mode: "random", auto_dj_avoid_repeat: saved })}
      readOnly={false}
      onChange={vi.fn()}
    />,
  );
  const control = screen.getByRole("switch", { name: "Play other artists before one comes back" });
  if (saved === true) expect(control).toBeChecked();
  else expect(control).not.toBeChecked();
});
