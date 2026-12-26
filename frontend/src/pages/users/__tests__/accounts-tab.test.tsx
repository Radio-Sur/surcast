import { fireEvent } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { fakeRole, fakeUser } from "@/mocks/accounts";
import { seedRoles } from "@/mocks/handlers/roles";
import { seedUsers } from "@/mocks/handlers/users";
import { server } from "@/mocks/server";
import { UsersPage } from "@/pages/users";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";

const admin = fakeUser({ id: "1", username: "admin", role: "admin" });
const presenter = fakeUser({ id: "2", username: "ania", role: "user", role_ids: ["presenter"] });
const demo = fakeUser({ id: "3", username: "guest", role: "demo" });

/** Records what is sent and passes the request on to the mock server. */
function record(method: "post" | "put", path: string) {
  const sent = vi.fn();
  server.use(
    http[method](path, async ({ request }) => {
      sent(await request.clone().json());
    }),
  );
  return sent;
}

function fill(field: HTMLElement, value: string) {
  fireEvent.change(field, { target: { value } });
}

async function row(username: string) {
  const cell = await screen.findByText(username, { selector: "td *" }, { timeout: 5000 });
  return within(cell.closest("tr")!);
}

async function openAction(user: ReturnType<typeof userEvent.setup>, username: string, action: string) {
  await user.click((await row(username)).getByRole("button", { name: "Actions" }));
  await user.click(await screen.findByRole("menuitem", { name: action }));
}

beforeEach(() => {
  setupAuth();
  seedRoles(fakeRole({ id: "presenter", name: "Presenter" }), fakeRole({ id: "librarian", name: "Librarian" }));
  seedUsers(admin, presenter, demo);
});

describe("Accounts", () => {
  it("shows type, roles, last sign-in and disabled accounts", async () => {
    seedUsers(admin, { ...presenter, is_active: false }, fakeUser({ id: "4", username: "nobody", role: "user" }));
    render(<UsersPage />);
    const ania = await row("ania");
    expect(ania.getByText("User")).toBeVisible();
    expect(await ania.findByText("Presenter")).toBeVisible();
    expect(ania.getByText("Disabled")).toBeVisible();
    expect(ania.getByText("Never")).toBeVisible();
    expect((await row("admin")).queryByText("Disabled")).not.toBeInTheDocument();
    expect((await row("nobody")).getByText("No roles")).toBeVisible();
  });

  it("creates a user with roles and shows it on the list", async () => {
    const sent = record("post", "/api/users");
    render(<UsersPage />);
    const user = userEvent.setup({ delay: null, pointerEventsCheck: 0 });
    await user.click(await screen.findByText("Add account", undefined, { timeout: 5000 }));
    fill(screen.getByLabelText(/^username/i), "marek");
    fill(screen.getByLabelText(/^display name/i), "Marek N.");
    await user.click(await screen.findByLabelText("Librarian"));
    fill(screen.getByLabelText(/^password/i), "safe-password");
    await user.click(screen.getByRole("button", { name: "Create" }));
    expect((await row("marek")).getByText("Librarian")).toBeVisible();
    expect(sent).toHaveBeenCalledWith({
      username: "marek",
      display_name: "Marek N.",
      password: "safe-password",
      role: "user",
      role_ids: ["librarian"],
    });
  });

  it("sends no roles for account types that do not use them", async () => {
    const sent = record("post", "/api/users");
    render(<UsersPage />);
    const user = userEvent.setup({ delay: null, pointerEventsCheck: 0 });
    await user.click(await screen.findByText("Add account", undefined, { timeout: 5000 }));
    fill(screen.getByLabelText(/^username/i), "boss");
    await user.click(await screen.findByLabelText("Librarian"));
    await user.selectOptions(screen.getByLabelText("Account type"), "admin");
    expect(screen.queryByRole("checkbox")).not.toBeInTheDocument();
    fill(screen.getByLabelText(/^password/i), "safe-password");
    await user.click(screen.getByRole("button", { name: "Create" }));
    await waitFor(() => expect(sent).toHaveBeenCalledOnce());
    expect(sent.mock.calls[0][0]).not.toHaveProperty("role_ids");
  });

  it("explains a taken username and keeps the form", async () => {
    render(<UsersPage />);
    const user = userEvent.setup({ delay: null, pointerEventsCheck: 0 });
    await user.click(await screen.findByText("Add account", undefined, { timeout: 5000 }));
    fill(screen.getByLabelText(/^username/i), "ania");
    fill(screen.getByLabelText(/^password/i), "safe-password");
    await user.click(screen.getByRole("button", { name: "Create" }));
    expect(await screen.findByText("This username is already taken.")).toBeInTheDocument();
    expect(screen.getByLabelText(/^username/i)).toHaveValue("ania");
  });

  it("edits roles and activity without touching the password", async () => {
    const sent = record("put", "/api/users/2");
    render(<UsersPage />);
    const user = userEvent.setup({ delay: null, pointerEventsCheck: 0 });
    await openAction(user, "ania", "Edit");
    const dialog = within(await screen.findByRole("dialog"));
    await user.click(await dialog.findByLabelText("Presenter"));
    await user.click(dialog.getByLabelText("Librarian"));
    await user.click(dialog.getByRole("switch", { name: "Active account" }));
    await user.click(dialog.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(sent).toHaveBeenCalledWith({
        display_name: "",
        role: "user",
        is_active: false,
        role_ids: ["librarian"],
      }),
    );
    expect(await (await row("ania")).findByText("Disabled")).toBeVisible();
  });

  it("sets a new password when one is typed", async () => {
    const sent = record("put", "/api/users/2");
    render(<UsersPage />);
    const user = userEvent.setup({ delay: null, pointerEventsCheck: 0 });
    await openAction(user, "ania", "Edit");
    fill(await screen.findByLabelText(/new password/i), "another-password");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(sent).toHaveBeenCalledWith(expect.objectContaining({ password: "another-password" })));
  });

  it("protects the own account but still lets it be renamed", async () => {
    seedUsers(admin, fakeUser({ id: "5", username: "second", role: "admin" }));
    const sent = record("put", "/api/users/1");
    render(<UsersPage />);
    const user = userEvent.setup({ delay: null, pointerEventsCheck: 0 });
    await user.click((await row("admin")).getByRole("button", { name: "Actions" }));
    expect(await screen.findByRole("menuitem", { name: "Delete" })).toHaveAttribute("aria-disabled", "true");
    await user.click(screen.getByRole("menuitem", { name: "Edit" }));
    const dialog = within(await screen.findByRole("dialog"));
    expect(dialog.getByLabelText("Account type")).toBeDisabled();
    expect(dialog.queryByRole("switch")).not.toBeInTheDocument();
    expect(dialog.queryByLabelText(/password/i)).not.toBeInTheDocument();
    expect(dialog.getByRole("link", { name: "My account" })).toHaveAttribute("href", "/account");
    fill(dialog.getByLabelText("Display name"), "Boss");
    await user.click(dialog.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(sent).toHaveBeenCalledWith({ display_name: "Boss" }));
  });

  it("protects the last active administrator, not every administrator", async () => {
    setupAuth({ id: "9", username: "elsewhere" });
    const former = fakeUser({ id: "5", username: "former", role: "admin", is_active: false });
    seedUsers(admin, former);
    render(<UsersPage />);
    const user = userEvent.setup({ delay: null, pointerEventsCheck: 0 });
    await user.click((await row("former")).getByRole("button", { name: "Actions" }));
    expect(await screen.findByRole("menuitem", { name: "Delete" })).not.toHaveAttribute("aria-disabled");
    await user.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("menu")).not.toBeInTheDocument());
    await openAction(user, "admin", "Edit");
    expect(await screen.findByLabelText("Account type")).toBeDisabled();
    expect(screen.getByText(/last active administrator/i)).toBeVisible();
  });

  it("offers the sandbox to demo accounts only and warns before it is lost", async () => {
    render(<UsersPage />);
    const user = userEvent.setup({ delay: null, pointerEventsCheck: 0 });
    await user.click((await row("ania")).getByRole("button", { name: "Actions" }));
    expect(await screen.findByRole("menuitem", { name: "Edit" })).toBeVisible();
    expect(screen.queryByRole("menuitem", { name: "Configure sandbox" })).not.toBeInTheDocument();
    await user.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("menu")).not.toBeInTheDocument());
    await openAction(user, "guest", "Edit");
    await user.selectOptions(await screen.findByLabelText("Account type"), "user");
    expect(screen.getByText(/deletes the sandbox/i)).toBeVisible();
  });

  it("resets two-factor sign-in of others after confirmation, never the own one", async () => {
    seedUsers({ ...admin, two_factor_enabled: true }, { ...presenter, two_factor_enabled: true }, demo);
    render(<UsersPage />);
    const user = userEvent.setup({ delay: null, pointerEventsCheck: 0 });
    for (const username of ["admin", "guest"]) {
      await user.click((await row(username)).getByRole("button", { name: "Actions" }));
      expect(await screen.findByRole("menuitem", { name: "Edit" })).toBeVisible();
      expect(screen.queryByRole("menuitem", { name: "Reset two-factor sign-in" })).not.toBeInTheDocument();
      await user.keyboard("{Escape}");
      await waitFor(() => expect(screen.queryByRole("menu")).not.toBeInTheDocument());
    }
    expect((await row("ania")).getByText("Two-factor")).toBeVisible();
    await openAction(user, "ania", "Reset two-factor sign-in");
    expect(await screen.findByText(/“ania” will be signed out on every device/)).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Reset" }));
    await waitFor(async () => expect((await row("ania")).queryByText("Two-factor")).not.toBeInTheDocument());
    expect((await row("admin")).getByText("Two-factor")).toBeVisible();
  });

  it("deletes an account after confirmation", async () => {
    render(<UsersPage />);
    const user = userEvent.setup({ delay: null, pointerEventsCheck: 0 });
    await openAction(user, "ania", "Delete");
    expect(await screen.findByText(/“ania” will lose access/)).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(screen.queryByText("ania")).not.toBeInTheDocument());
  });

  it("offers a retry when the list cannot be loaded", async () => {
    server.use(
      http.get("/api/users", () => HttpResponse.json({ code: "INTERNAL", error: "boom" }, { status: 500 }), {
        once: true,
      }),
    );
    render(<UsersPage />);
    await userEvent
      .setup({ delay: null, pointerEventsCheck: 0 })
      .click(await screen.findByRole("button", { name: "Retry" }));
    expect(await screen.findByText("ania")).toBeVisible();
  });
});
