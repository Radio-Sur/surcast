import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it } from "vitest";
import { WebhookList } from "@/components/webhooks/webhook-list";
import { fakeWebhook, fakeWebhookDelivery } from "@/mocks/data";
import { seedWebhookDeliveries, seedWebhooks } from "@/mocks/handlers/webhooks";
import { server } from "@/mocks/server";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { WebhookEvent } from "@/types/webhooks";

const chat = fakeWebhook({
  id: "w1",
  name: "Now playing",
  events: ["song.changed", "live.started"],
  last_delivery: fakeWebhookDelivery({ state: "failed", response_status: 404, error: "status", attempts: 1 }),
});
const site = fakeWebhook({
  id: "w2",
  name: "Website",
  kind: "generic",
  events: ["station.stopped"],
  config: { url: "https://example.com/hook", has_secret: true },
});

let sent: { method: string; path: string; body: unknown }[];

beforeEach(() => {
  setupAuth();
  sent = [];
  seedWebhooks(chat, site);
  const record = async ({ request }: { request: Request }) => {
    sent.push({ method: request.method, path: new URL(request.url).pathname, body: await request.clone().json() });
    // Falls through to the stateful handlers.
  };
  server.use(
    http.post("/api/stations/s1/webhooks", record),
    http.post("/api/stations/s1/webhooks/:id/test", record),
    http.put("/api/stations/s1/webhooks/:id", record),
  );
});

type User = ReturnType<typeof userEvent.setup>;

async function choose(user: User, label: string, option: string) {
  await user.click(await screen.findByRole("combobox", { name: label }));
  await user.click(await screen.findByRole("option", { name: option }));
}

async function fill(user: User, label: string, text: string) {
  const field = screen.getByRole("textbox", { name: label });
  await user.clear(field);
  await user.click(field);
  await user.paste(text);
}

async function openAction(user: User, webhook: string, action: string) {
  const row = await screen.findByRole("listitem", { name: webhook });
  await user.click(within(row).getByRole("button", { name: "Actions" }));
  await user.click(screen.getByRole("menuitem", { name: action }));
  return screen.findByRole("dialog");
}

describe("WebhookList", () => {
  it("shows what a webhook sends and why the last delivery failed", async () => {
    render(<WebhookList owner="s1" />);
    const row = await screen.findByRole("listitem", { name: "Now playing" });
    expect(within(row).getByText("Discord")).toBeInTheDocument();
    expect(within(row).getByText("New title · DJ on air")).toBeInTheDocument();
    expect(within(row).getByText("Not delivered")).toBeInTheDocument();
    expect(within(row).getByText(/does not know this address \(error 404\)/)).toBeInTheDocument();
    expect(within(screen.getByRole("listitem", { name: "Website" })).getByText("Nothing sent yet")).toBeInTheDocument();
  });

  it("asks for what the chosen service needs and creates the webhook", async () => {
    seedWebhooks();
    render(<WebhookList owner="s1" />);
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: "Add webhook" }));
    await choose(user, "Send to", "Telegram");
    await fill(user, "Name", "Channel");
    await fill(user, "Chat", "@rock");
    await fill(user, "Bot token", "nonsense");
    const save = screen.getByRole("button", { name: "Save" });
    expect(screen.getByText(/A token looks like/)).toBeInTheDocument();
    expect(save).toBeDisabled();
    await fill(user, "Bot token", "12:ab");
    await fill(user, "Your own text", "On air: ");
    await user.click(screen.getByText("{{title}}"));
    await user.click(save);

    expect(await screen.findByRole("listitem", { name: "Channel" })).toBeInTheDocument();
    expect(sent).toEqual([
      {
        method: "POST",
        path: "/api/stations/s1/webhooks",
        body: {
          name: "Channel",
          kind: "telegram",
          events: ["song.changed"],
          config: { token: "12:ab", chat_id: "@rock" },
          message: "On air: {{title}}",
        },
      },
    ]);
  });

  it("previews the message and offers the tags of the chosen events", async () => {
    render(<WebhookList owner="s1" />);
    const user = userEvent.setup();
    await openAction(user, "Now playing", "Edit");
    expect(await screen.findByText("Ready-made text for song.changed")).toBeInTheDocument();
    await choose(user, "Event", "DJ on air");
    expect(await screen.findByText("Ready-made text for live.started")).toBeInTheDocument();

    expect(screen.getByText("{{dj}}")).toBeInTheDocument();
    await user.click(screen.getByRole("checkbox", { name: "DJ on air" }));
    expect(screen.queryByText("{{dj}}")).not.toBeInTheDocument();
    await fill(user, "Your own text", "Now , live");
    screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Your own text" }).setSelectionRange(4, 4);
    await user.click(screen.getByText("{{title}}"));
    expect(await screen.findByText("Now Midnight Signal, live")).toBeInTheDocument();

    await user.click(screen.getByRole("checkbox", { name: "New title" }));
    expect(screen.getByText("Choose at least one event.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
  });

  it("points out a mistake in the message", async () => {
    render(<WebhookList owner="s1" />);
    const user = userEvent.setup();
    await openAction(user, "Now playing", "Edit");
    await fill(user, "Your own text", "{{nope}}");
    expect(await screen.findByText('The message contains an error: unknown tag "nope"')).toBeInTheDocument();
  });

  it("keeps a stored key unless it is replaced or removed", async () => {
    render(<WebhookList owner="s1" />);
    const user = userEvent.setup();
    await openAction(user, "Website", "Edit");
    expect(screen.getByRole("textbox", { name: /^Signing key/ })).toHaveValue("");
    expect(screen.queryByRole("textbox", { name: "Your own text" })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

    await openAction(user, "Website", "Edit");
    await user.click(screen.getByRole("checkbox", { name: "Remove the key and stop signing" }));
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(sent).toHaveLength(2));
    expect(sent.map(({ body }) => (body as { config: unknown }).config)).toEqual([
      { url: "https://example.com/hook" },
      { url: "https://example.com/hook", secret: "" },
    ]);
  });

  it("does not ask again for an address it cannot show", async () => {
    render(<WebhookList owner="s1" />);
    const user = userEvent.setup();
    await openAction(user, "Now playing", "Edit");
    expect(screen.getByPlaceholderText("Saved. Leave empty to keep it.")).toHaveValue("");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(sent).toHaveLength(1));
    expect(sent[0].body).toMatchObject({ config: {} });
  });

  it("switches off, and says why switching failed", async () => {
    render(<WebhookList owner="s1" />);
    const user = userEvent.setup();
    const toggle = await screen.findByRole("switch", { name: "Website enabled" });
    await user.click(toggle);
    await waitFor(() => expect(toggle).not.toBeChecked());
    expect(sent).toEqual([{ method: "PUT", path: "/api/stations/s1/webhooks/w2", body: { enabled: false } }]);

    server.use(
      http.put("/api/stations/s1/webhooks/:id", () =>
        HttpResponse.json({ code: "WEBHOOK_TARGET_PRIVATE", error: "x" }, { status: 400 }),
      ),
    );
    await waitFor(() => expect(toggle).toBeEnabled());
    await user.click(toggle);
    expect(await screen.findByText(/Only administrators may use it/)).toBeInTheDocument();
    expect(toggle).not.toBeChecked();
  });

  it("tests a chosen event and reports the answer in the dialog", async () => {
    render(<WebhookList owner="s1" />);
    const user = userEvent.setup();
    const dialog = await openAction(user, "Now playing", "Send a test");
    await user.click(within(dialog).getByRole("button", { name: "Send" }));
    expect(await within(dialog).findByText("It arrived.")).toBeInTheDocument();

    server.use(
      http.post("/api/stations/s1/webhooks/:id/test", async ({ request }) => {
        const { event_type } = (await request.json()) as { event_type: WebhookEvent };
        const refused = { event_type, state: "failed", error: "address_refused", response_status: null } as const;
        return HttpResponse.json(fakeWebhookDelivery(refused));
      }),
    );
    await choose(user, "Event", "DJ on air");
    expect(within(dialog).queryByText("It arrived.")).not.toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "Send" }));
    expect(await within(dialog).findByText(/server's own network/)).toBeInTheDocument();
    expect(sent.map(({ body }) => body)).toEqual([{ event_type: "song.changed" }]);
  });

  it("pages through the history", async () => {
    seedWebhookDeliveries(
      fakeWebhookDelivery({ state: "pending", attempts: 2, error: "timeout", response_status: null }),
      ...Array.from({ length: 10 }, () => fakeWebhookDelivery()),
      fakeWebhookDelivery({ event_type: "live.started", state: "failed", error: "outdated", attempts: 0 }),
    );
    render(<WebhookList owner="s1" />);
    const user = userEvent.setup();
    const dialog = await openAction(user, "Now playing", "History");
    expect(await within(dialog).findByText("Failed, will be tried again")).toBeInTheDocument();
    expect(within(dialog).getByText(/2 attempts/)).toBeInTheDocument();
    expect(within(dialog).getByText("The target did not answer in time.")).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: /next page/i }));
    expect(await within(dialog).findByText(/no longer up to date/)).toBeInTheDocument();
  });

  it("deletes only after a confirmation", async () => {
    render(<WebhookList owner="s1" />);
    const user = userEvent.setup();
    const dialog = await openAction(user, "Website", "Delete");
    expect(screen.getByText(/Website will no longer receive anything/)).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(screen.queryByRole("listitem", { name: "Website" })).not.toBeInTheDocument());
    expect(screen.getByRole("listitem", { name: "Now playing" })).toBeInTheDocument();
  });

  it("offers events of the server only to webhooks of the server", async () => {
    seedWebhooks();
    const user = userEvent.setup();
    const { unmount } = render(<WebhookList owner="s1" />);
    await user.click(await screen.findByRole("button", { name: "Add webhook" }));
    expect(await screen.findByRole("checkbox", { name: "New title" })).toBeInTheDocument();
    expect(screen.queryByRole("checkbox", { name: "Backup failed" })).not.toBeInTheDocument();
    unmount();

    server.use(
      http.post("/api/admin/webhooks", async ({ request }) => {
        sent.push({ method: "POST", path: "/api/admin/webhooks", body: await request.clone().json() });
      }),
    );
    render(<WebhookList owner={null} />);
    await user.click(await screen.findByRole("button", { name: "Add webhook" }));
    await choose(user, "Send to", "Website or program");
    await fill(user, "Name", "Alarm");
    await fill(user, "Address", "https://example.com/alarm");
    await user.click(screen.getByRole("checkbox", { name: "New title" }));
    await user.click(screen.getByRole("checkbox", { name: "Backup failed" }));
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByRole("listitem", { name: "Alarm" })).toBeInTheDocument();
    expect(sent[0]).toMatchObject({ path: "/api/admin/webhooks", body: { events: ["backup.failed"] } });
  });
});
