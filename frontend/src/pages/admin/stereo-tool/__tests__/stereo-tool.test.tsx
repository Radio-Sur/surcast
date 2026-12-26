import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it } from "vitest";
import { seedStereoTool } from "@/mocks/handlers/stereo-tool";
import { server } from "@/mocks/server";
import { AdminStereoToolPage } from "@/pages/admin/stereo-tool";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";

const program = new File(["\x7fELF"], "stereo_tool_cmd_64");
const fileInput = () => document.querySelector('input[type="file"]') as HTMLInputElement;

beforeEach(() => setupAuth());

describe("AdminStereoToolPage", () => {
  it("installs the program and shows its version", async () => {
    render(<AdminStereoToolPage />);
    const user = userEvent.setup();
    expect(await screen.findByText("Not installed")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Download page" })).toHaveAttribute(
      "href",
      expect.stringContaining("thimeo.com"),
    );
    expect(screen.queryByRole("button", { name: "Remove program" })).not.toBeInTheDocument();

    server.use(
      http.post(
        "/api/admin/stereo-tool/software",
        () => HttpResponse.json({ code: "STEREO_TOOL_FILE_INVALID", error: "no" }, { status: 400 }),
        { once: true },
      ),
    );
    await user.upload(fileInput(), program);
    expect(await screen.findByText(/not a Linux program for the processor/)).toBeInTheDocument();
    expect(screen.getByText("Not installed")).toBeInTheDocument();

    await user.upload(fileInput(), program);
    expect(await screen.findByText("Installed version: 11.08")).toBeInTheDocument();
  });

  it("asks before it removes the program", async () => {
    seedStereoTool({ software: { installed: true, version: "11.08" } });
    render(<AdminStereoToolPage />);
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: "Remove program" }));
    const dialog = await screen.findByRole("dialog", { name: "Remove Stereo Tool?" });
    expect(screen.getByText("Installed version: 11.08")).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "Remove program" }));
    expect(await screen.findByText("Not installed")).toBeInTheDocument();
  });

  it("saves a key without showing it again, and removes it", async () => {
    const saved: unknown[] = [];
    server.use(
      http.put("/api/admin/stereo-tool", async ({ request }) => {
        saved.push(await request.clone().json());
      }),
    );
    seedStereoTool({ software: { installed: true, version: "11.08", error: "license_key: rejected" } });
    render(<AdminStereoToolPage />);
    const user = userEvent.setup();
    const field = await screen.findByLabelText("Licence key");
    expect(screen.getByText("Stereo Tool does not accept the licence key.")).toBeInTheDocument();
    expect(field).toHaveAttribute("type", "password");
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();

    await user.type(field, " <abc> ");
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText("A key is saved. It is not shown again.")).toBeInTheDocument();
    expect(field).toHaveValue("");
    await user.click(screen.getByRole("button", { name: "Remove key" }));
    await waitFor(() => expect(screen.queryByRole("button", { name: "Remove key" })).not.toBeInTheDocument());
    expect(saved).toEqual([{ license_key: "<abc>" }, { license_key: "" }]);
  });
});
