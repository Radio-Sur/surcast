import { http } from "msw";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { APP_CODE, APP_SECRET, seedTwoFactor } from "@/mocks/handlers/two-factor";
import { server } from "@/mocks/server";
import { TwoFactorSection } from "@/pages/account/two-factor-section";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";

vi.mock("@/lib/save-blob", () => ({ saveBlob: vi.fn() }));

import { saveBlob } from "@/lib/save-blob";

beforeEach(() => {
  setupAuth();
  vi.mocked(saveBlob).mockClear();
});

async function open(button: string) {
  render(<TwoFactorSection />);
  const user = userEvent.setup({ delay: null });
  const clipboard = vi.spyOn(navigator.clipboard, "writeText");
  await user.click(await screen.findByRole("button", { name: button }, { timeout: 5000 }));
  return { user, clipboard, dialog: within(await screen.findByRole("dialog")) };
}

describe("Two-factor sign-in", () => {
  it("is turned on with the password, a code and saved recovery codes", async () => {
    const { user, clipboard, dialog } = await open("Turn on");
    const password = dialog.getByLabelText(/^your password/i);
    await user.type(password, "wrong{Enter}");
    expect(await dialog.findByText("The current password is wrong.")).toBeVisible();
    await user.clear(password);
    await user.type(password, "right-password{Enter}");

    expect(await dialog.findByRole("img", { name: "QR code for the authenticator app" })).toBeVisible();
    expect(dialog.getByText(APP_SECRET.match(/.{4}/g)!.join(" "))).toBeVisible();
    expect(dialog.getByRole("link", { name: "Open in an app on this device" })).toHaveAttribute(
      "href",
      expect.stringContaining(`otpauth://totp/Surcast:admin?secret=${APP_SECRET}`),
    );
    await user.type(dialog.getByLabelText(/^code from the app/i), "000000");
    expect(await dialog.findByText(/the code is wrong/i)).toBeVisible();
    expect(localStorage.getItem("access_token")).toBe("mock-token");
    await user.type(dialog.getByLabelText(/^code from the app/i), APP_CODE);

    const codes = (await dialog.findAllByRole("listitem")).map((item) => item.textContent);
    expect(codes).toHaveLength(10);
    // The old tokens stopped working the moment it was turned on.
    expect(localStorage.getItem("access_token")).toBe("two-factor-access");
    expect(localStorage.getItem("refresh_token")).toBe("two-factor-refresh");

    await user.click(dialog.getByRole("button", { name: "Copy" }));
    expect(clipboard).toHaveBeenCalledWith(codes.join("\n"));
    await user.click(dialog.getByRole("button", { name: "Download" }));
    const [file, name] = vi.mocked(saveBlob).mock.calls[0];
    expect(name).toBe("surcast-recovery-codes.txt");
    expect(await file.text()).toContain(codes.join("\n"));

    await user.keyboard("{Escape}");
    expect(dialog.getByRole("button", { name: "Done" })).toBeDisabled();
    await user.click(dialog.getByRole("checkbox", { name: "I saved them" }));
    await user.click(dialog.getByRole("button", { name: "Done" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(await screen.findByText("10 recovery codes left.")).toBeVisible();
  });

  it("does not claim that codes were copied when the browser refuses", async () => {
    seedTwoFactor();
    const { user, clipboard, dialog } = await open("New recovery codes");
    clipboard.mockRejectedValue(new Error("not allowed"));
    await user.type(dialog.getByLabelText(/^code from the app/i), `${APP_CODE}{Enter}`);
    await user.click(await dialog.findByRole("button", { name: "Copy" }));
    expect(await screen.findByText(/did not allow copying/i)).toBeInTheDocument();
    expect(screen.queryByText("Recovery codes copied")).not.toBeInTheDocument();
  });

  it("warns when few recovery codes are left and replaces them", async () => {
    seedTwoFactor(2);
    const { user, dialog } = await open("New recovery codes");
    expect(screen.getByText(/^only 2 recovery codes left/i)).toBeInTheDocument();
    await user.type(dialog.getByLabelText(/^code from the app/i), "000000{Enter}");
    expect(await dialog.findByText(/the code is wrong/i)).toBeVisible();
    await user.click(dialog.getByRole("button", { name: "Use a recovery code" }));
    await user.type(dialog.getByLabelText(/^recovery code/i), "gen1-code-0000-0001{Enter}");
    expect(await dialog.findByText("gen2-code-0000-0009")).toBeVisible();
    await user.click(dialog.getByRole("checkbox", { name: "I saved them" }));
    await user.click(dialog.getByRole("button", { name: "Done" }));
    expect(await screen.findByText("10 recovery codes left.")).toBeInTheDocument();
  });

  it("is turned off with the password and a code", async () => {
    seedTwoFactor();
    const sent = vi.fn();
    server.use(
      http.post("/api/account/two-factor/disable", async ({ request }) => {
        sent(await request.clone().json());
      }),
    );
    const { user, dialog } = await open("Turn off");
    await user.type(dialog.getByLabelText(/^code from the app/i), APP_CODE);
    expect(sent).not.toHaveBeenCalled();
    expect(dialog.getByRole("button", { name: "Turn off" })).toBeDisabled();
    await user.type(dialog.getByLabelText(/^your password/i), "right-password");
    await user.click(dialog.getByRole("button", { name: "Turn off" }));
    expect(await screen.findByRole("button", { name: "Turn on" })).toBeInTheDocument();
    expect(sent.mock.calls).toEqual([[{ password: "right-password", code: APP_CODE }]]);
  });
});
