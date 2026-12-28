import { HttpResponse, http } from "msw";
import { type RefObject, useImperativeHandle, useRef } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { CodeEditorProps } from "@/components/code-editor";
import { seedPythonStatus, seedTtsRule, seedTtsTemplate } from "@/mocks/handlers/tts";
import { server } from "@/mocks/server";
import { AdminTtsPage } from "@/pages/admin/tts";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { SaveTtsSettings, TtsPreviewRequest } from "@/types/tts";

// jsdom cannot run Monaco. The stand-in keeps the contract of `CodeEditor`.
vi.mock("@/components/code-editor/monaco-editor", () => ({
  default: function TextareaEditor({ ref, defaultValue, onChange, label }: CodeEditorProps) {
    const field = useRef<HTMLTextAreaElement>(null) as RefObject<HTMLTextAreaElement>;
    useImperativeHandle(ref, () => ({
      insert: (text) => {
        const { selectionStart, selectionEnd } = field.current;
        field.current.setRangeText(text, selectionStart, selectionEnd, "end");
        onChange(field.current.value);
      },
    }));
    return (
      <textarea ref={field} aria-label={label} defaultValue={defaultValue} onChange={(e) => onChange(e.target.value)} />
    );
  },
}));

beforeEach(() => {
  setupAuth();
});

async function openPage(tab?: RegExp) {
  const user = userEvent.setup();
  render(<AdminTtsPage />, { route: "/admin/tts" });
  await screen.findByRole("heading", { name: "TTS" });
  if (tab) await user.click(screen.getByRole("tab", { name: tab }));
  return user;
}

function captureSettings() {
  const saved: SaveTtsSettings[] = [];
  server.events.removeAllListeners();
  server.events.on("request:start", async ({ request }) => {
    if (request.method === "PUT") saved.push(await request.clone().json());
  });
  return saved;
}

describe("TTS providers", () => {
  it("saves the new order and leaves the stored key out of the request", async () => {
    const saved = captureSettings();
    const user = await openPage(/providers/i);
    const save = await screen.findByRole("button", { name: "Save" });
    expect(save).toBeDisabled();

    await user.click(screen.getByRole("button", { name: "Move down: ElevenLabs" }));
    await user.click(save);

    await screen.findByText("TTS settings saved");
    expect(saved).toHaveLength(1);
    expect(saved[0].providers.map((p) => p.provider)).toEqual(["edge", "elevenlabs", "gtts"]);
    expect(saved[0].providers.some((p) => "api_key" in p)).toBe(false);
    expect(save).toBeDisabled();
  });

  it("removes the stored key only after an explicit choice", async () => {
    const saved = captureSettings();
    const user = await openPage(/providers/i);
    await user.click(await screen.findByRole("button", { name: "Remove key" }));
    await user.click(screen.getByRole("button", { name: "Save" }));

    expect(await screen.findByLabelText("API key")).toHaveValue("");
    expect(saved[0].providers[0]).toMatchObject({ provider: "elevenlabs", api_key: "" });
  });

  it("accepts a typed voice when the voice list is unavailable", async () => {
    server.use(
      http.get("/api/admin/tts/voices/:provider", () =>
        HttpResponse.json({ error: "x", code: "TTS_VOICES_UNAVAILABLE" }, { status: 409 }),
      ),
    );
    const saved = captureSettings();
    const user = await openPage(/providers/i);
    const [voice] = await screen.findAllByRole("combobox", { name: "Default voice" });
    await user.type(voice, "my-voice");
    await screen.findByText(/voice list could not be loaded/i);
    await user.click(screen.getByRole("button", { name: "Save" }));

    await screen.findByText("TTS settings saved");
    expect(saved[0].providers[0].voice).toBe("my-voice");
  });
});

describe("TTS templates", () => {
  it("creates a script after its preview showed an error", async () => {
    const traceback = "File \"script.py\", line 1\nNameError: name 'foo' is not defined";
    server.use(
      http.post("/api/admin/tts/preview", () =>
        HttpResponse.json({ text: null, error: traceback, provider: null, audio: null, failures: [] }),
      ),
    );
    const user = await openPage();
    await user.click(await screen.findByRole("button", { name: "New template" }));
    const dialog = within(await screen.findByRole("dialog"));
    await user.type(dialog.getByLabelText(/^Name/), "News");
    await user.click(dialog.getByRole("button", { name: "Python" }));
    await user.type(await dialog.findByLabelText("Script"), "print(foo)");
    await user.click(dialog.getByRole("button", { name: "Show text" }));

    expect(await dialog.findByText(/NameError/)).toHaveTextContent(traceback, { normalizeWhitespace: false });

    await user.click(dialog.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(await screen.findByRole("cell", { name: "News" })).toBeInTheDocument();
  });

  it("inserts a tag at the cursor", async () => {
    seedTtsTemplate({ name: "Intro", content: "Now  plays" });
    const user = await openPage();
    await user.click(await screen.findByRole("button", { name: "Edit template Intro" }));
    const content = await screen.findByLabelText<HTMLTextAreaElement>("Text");
    content.setSelectionRange(4, 4);
    await user.click(screen.getByRole("button", { name: /\{\{next\.artist\}\}/ }));

    expect(content).toHaveValue("Now {{next.artist}} plays");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await screen.findByText("Template saved");
    await user.click(screen.getByRole("button", { name: "Edit template Intro" }));
    expect(await screen.findByLabelText("Text")).toHaveValue("Now {{next.artist}} plays");
  });

  it("shows the error of a template while it is typed", async () => {
    server.use(
      http.post("/api/admin/tts/preview", async ({ request }) => {
        const { content } = (await request.json()) as TtsPreviewRequest;
        const error = content.includes("nxt") ? 'line 1, column 1: unknown tag "nxt"' : null;
        return HttpResponse.json({ text: null, error, provider: null, audio: null, failures: [] });
      }),
    );
    seedTtsTemplate({ name: "Intro", content: "" });
    const user = await openPage();
    await user.click(await screen.findByRole("button", { name: "Edit template Intro" }));
    const content = await screen.findByLabelText("Text");
    await user.type(content, "{{{{nxt}}");
    expect(await screen.findByText('line 1, column 1: unknown tag "nxt"')).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();

    await user.clear(content);
    await waitFor(() => expect(screen.queryByText(/unknown tag/)).not.toBeInTheDocument());
  });

  it("leads to the Python tab while script suggestions are unavailable", async () => {
    seedPythonStatus({ state: "missing", packages: [] });
    seedTtsTemplate({ name: "News", kind: "python", content: "print(1)" });
    const user = await openPage();
    await user.click(await screen.findByRole("button", { name: "Edit template News" }));
    await user.click(await screen.findByRole("button", { name: "Go to Python libraries" }));

    expect(await screen.findByRole("button", { name: "Set up the environment" })).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("plays the recording and warns about providers that failed first", async () => {
    server.use(
      http.post("/api/admin/tts/preview", () =>
        HttpResponse.json({
          text: "Hello",
          error: null,
          provider: "gtts",
          audio: "data:audio/mpeg;base64,SUQz",
          failures: [{ provider: "edge", message: "connection refused" }],
        }),
      ),
    );
    seedTtsTemplate({ name: "Intro" });
    const user = await openPage();
    await user.click(await screen.findByRole("button", { name: "Edit template Intro" }));
    await user.click(screen.getByRole("button", { name: "Listen" }));

    expect(await screen.findByLabelText("Announcement recording")).toHaveAttribute(
      "src",
      "data:audio/mpeg;base64,SUQz",
    );
    expect(screen.getByText("Voice generated by gTTS")).toBeInTheDocument();
    expect(screen.getByText("connection refused")).toBeInTheDocument();
  });

  it("explains why a template used by a rule stays", async () => {
    const template = seedTtsTemplate({ name: "Intro" });
    seedTtsRule({ template_id: template.id });
    const user = await openPage();
    await user.click(await screen.findByRole("button", { name: "Delete template Intro" }));
    expect(screen.getByText(/Ad breaks that use it will play without this speech/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Delete" }));

    expect(await screen.findByText(/At least one TTS rule uses this template/)).toBeInTheDocument();
  });
});

describe("Python libraries", () => {
  it("shows the installation and then the new package", async () => {
    const user = await openPage(/python/i);
    await user.type(await screen.findByLabelText("Add a library"), "feedparser>=6");
    await user.click(screen.getByRole("button", { name: "Install" }));

    expect(await screen.findByRole("progressbar", { name: "Installing" })).toBeInTheDocument();
    expect(await screen.findByText("Ready", {}, { timeout: 5000 })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Remove feedparser" })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Remove requests" })).not.toBeInTheDocument();
  });

  it("shows why the setup failed and retries it", async () => {
    seedPythonStatus({ state: "failed", error: "No matching distribution found", packages: [] });
    const user = await openPage(/python/i);
    expect(await screen.findByText("No matching distribution found")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("progressbar", { name: "Installing" })).toBeInTheDocument();
  });
});

describe("TTS access", () => {
  it("does not load anything for users who are not admins", async () => {
    let requests = 0;
    server.use(
      http.get("/api/auth/me", () =>
        HttpResponse.json({ id: "2", username: "dj", role: "user", created_at: "2026-01-01T00:00:00Z" }),
      ),
      http.get("/api/admin/tts/*", () => {
        requests++;
        return HttpResponse.json([]);
      }),
    );
    render(<AdminTtsPage />, { route: "/admin/tts" });
    await new Promise((resolve) => setTimeout(resolve, 200));
    expect(screen.queryByRole("tab")).not.toBeInTheDocument();
    expect(requests).toBe(0);
  });
});
