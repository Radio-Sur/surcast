import { fireEvent } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { fakeApiKey, fakeStation } from "@/mocks/data";
import { seedApiKeys } from "@/mocks/handlers/api-keys";
import { server } from "@/mocks/server";
import { ApiTokensSection } from "@/pages/account/api-tokens-section";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { ApiKey } from "@/types/api-keys";

const STATIONS = [fakeStation({ id: "s1", name: "Rock" }), fakeStation({ id: "s2", name: "Jazz" })];

async function open(...tokens: ApiKey[]) {
  seedApiKeys(...tokens);
  render(<ApiTokensSection />);
  await screen.findByRole("button", { name: "New token" }, { timeout: 5000 });
  return userEvent.setup({ delay: null, pointerEventsCheck: 0 });
}

/** Records what is sent to a path and passes it on. */
function record(method: "post" | "put", path: string) {
  const sent = vi.fn();
  server.use(
    http[method](path, async ({ request }) => {
      sent(await request.clone().json());
    }),
  );
  return sent;
}

function rightsOf(name: string) {
  const token = screen.getByText(name).closest("li") as HTMLElement;
  const rights = within(token).getByRole("list", { name: "What it may do" });
  return within(rights)
    .getAllByRole("listitem")
    .map((item) => item.textContent);
}

/** One choice in the table of areas. Queries by role are slow in a form this big. */
const choice = (area: string, name: string) =>
  within(screen.getByLabelText(area, { selector: "[role=group]" })).getByText(name);

beforeEach(() => {
  setupAuth();
  server.use(http.get("/api/stations", () => HttpResponse.json(STATIONS)));
});

describe("API tokens", () => {
  it("shows the rights of every token at a glance", async () => {
    await open(
      fakeApiKey({ name: "Website", scopes: ["metadata:read"] }),
      fakeApiKey({ name: "Backup script" }),
      fakeApiKey({
        name: "Studio",
        scopes: ["metadata:read", "playback:write", "queue:write", "library:read", "library:delete"],
        station_ids: ["s2", "deleted"],
      }),
    );
    expect(rightsOf("Website")).toEqual(["Only metadata"]);
    expect(rightsOf("Backup script")).toEqual(["Everything my account may do"]);
    expect(rightsOf("Studio")).toEqual([
      "Playback: Control",
      "Queue: Read and change",
      "Music library: Read",
      "Delete songs and files",
      "Only Jazz",
    ]);
    expect(screen.getByRole("link", { name: "How to use the API" })).toHaveAttribute("href", "/api/docs");
  });

  it("creates a token with chosen rights and shows it once", async () => {
    const sent = record("post", "/api/api-keys");
    const user = await open();
    await user.click(screen.getByRole("button", { name: "New token" }));
    fireEvent.change(screen.getByLabelText(/^Name/), { target: { value: " Studio " } });
    fireEvent.change(screen.getByLabelText("Valid until"), { target: { value: "2199-12-31" } });
    await user.click(screen.getByLabelText("Custom"));
    await user.click(choice("Queue", "Read and change"));
    await user.click(choice("Reports", "Read"));
    await user.click(screen.getByLabelText("Only some stations"));
    const create = screen.getByText("Create", { selector: "button" });
    expect(create).toBeDisabled();
    await user.click(screen.getByLabelText("Stations", { selector: "input" }));
    await user.click(await screen.findByText("Jazz"));
    await user.click(create);

    const token = await screen.findByText(/^sur_secret_/);
    expect(sent).toHaveBeenCalledExactlyOnceWith({
      name: "Studio",
      scopes: ["metadata:read", "queue:write", "reports:read"],
      station_ids: ["s2"],
      expires_at: new Date("2199-12-31T23:59:59").toISOString(),
    });
    await user.click(screen.getByText("I have copied it"));
    await waitFor(() => expect(token).not.toBeInTheDocument());
    expect(await screen.findByText("Studio")).toBeInTheDocument();
  });

  it("does not offer rights the account itself lacks", async () => {
    server.use(http.get("/api/api-keys/scopes", () => HttpResponse.json(["metadata:read", "queue:read"])));
    const user = await open(fakeApiKey({ name: "Old", scopes: ["metadata:read", "live:write"] }));
    await user.click(screen.getByRole("button", { name: "New token" }));
    await user.click(screen.getByLabelText("Custom"));
    expect(choice("Queue", "Read")).toBeEnabled();
    expect(choice("Queue", "Read and change")).toBeDisabled();
    expect(choice("Live", "Read and change")).toBeDisabled();
    expect(screen.getByLabelText("Delete songs and files")).toBeDisabled();
    // Playback, stations, program, library, playlists, mounts, live, recordings, reports, webhooks and server.
    expect(screen.getAllByText("Your account cannot do this itself.")).toHaveLength(11);

    // A token from better times keeps its rights while other things are changed.
    await user.click(screen.getByText("Cancel"));
    await user.click(screen.getByLabelText("Edit Old"));
    expect(await screen.findByText("Edit token Old")).toBeInTheDocument();
    expect(choice("Live", "Read and change")).toBeEnabled();
    expect(choice("Live", "Read and change")).toHaveAttribute("aria-pressed", "true");
  });

  it("narrows an existing token and leaves its expiry alone", async () => {
    const sent = record("put", "/api/api-keys/k1");
    const user = await open(
      fakeApiKey({ id: "k1", name: "Studio", station_ids: ["s1", "deleted"], expires_at: "2199-01-01T10:20:30Z" }),
    );
    await user.click(screen.getByLabelText("Edit Studio"));
    expect(screen.getByLabelText("Everything my account may do")).toBeChecked();
    await user.click(screen.getByLabelText("Only metadata"));
    await user.click(screen.getByText("Save"));
    await waitFor(() => expect(rightsOf("Studio")).toEqual(["Only metadata", "Only Rock"]));
    expect(sent).toHaveBeenCalledExactlyOnceWith({ name: "Studio", scopes: ["metadata:read"], station_ids: ["s1"] });
  });

  it("switches a token off, and tells when that fails", async () => {
    const user = await open(fakeApiKey({ id: "k1", name: "Studio" }));
    const active = screen.getByRole("switch", { name: "Studio is active" });
    await user.click(active);
    await waitFor(() => expect(active).not.toBeChecked());
    server.use(
      http.put("/api/api-keys/k1", () =>
        HttpResponse.json({ code: "TOKEN_SCOPE_UNAVAILABLE", error: "prose", category: "auth" }, { status: 403 }),
      ),
    );
    await user.click(active);
    expect(await screen.findByText(/rights that your account does not have/)).toBeInTheDocument();
    expect(active).not.toBeChecked();
  });

  it("deletes a token only after a question", async () => {
    const user = await open(fakeApiKey({ name: "Studio" }));
    await user.click(screen.getByRole("button", { name: "Delete Studio" }));
    expect(screen.getByRole("heading", { name: "Delete token Studio?" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Delete" }));
    expect(await screen.findByText("You have no tokens yet.")).toBeInTheDocument();
  });
});
