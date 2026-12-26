import { configure } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { formatAge } from "@/lib/format-age";
import { uploadName } from "@/lib/services/backups";
import { fakeBackup, seedBackups } from "@/mocks/handlers/backups";
import { server } from "@/mocks/server";
import { AdminBackupsPage } from "@/pages/admin/backups";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { BackupRun, BackupSettings } from "@/types/backups";

configure({ asyncUtilTimeout: 5000 });

const NAME = "surcast-2026-03-02_04-00-00.zip";

const run = (overrides: Partial<BackupRun>): BackupRun => ({
  id: "run-1",
  state: "completed",
  file_name: NAME,
  error: null,
  error_code: null,
  finished_at: "2026-03-02T03:00:00Z",
  ...overrides,
});

beforeEach(async () => {
  await i18n.changeLanguage("en");
  setupAuth();
});

async function open() {
  render(<AdminBackupsPage />);
  await screen.findByRole("heading", { name: "Existing backups" });
  return userEvent.setup();
}

describe("AdminBackupsPage", () => {
  it("lists backups with their contents and refuses to restore an unusable one", async () => {
    seedBackups({
      backups: [
        fakeBackup({ includes_music: true, includes_recordings: true }),
        fakeBackup({ file_name: "broken.zip", trigger: null, restorable: false }),
      ],
    });
    await open();
    const [first, second] = screen.getAllByRole("listitem").map((item) => within(item));
    expect(first.getByText("5.0 MB · Database, jingles, presets, music, recordings")).toBeVisible();
    expect(first.getByText("Scheduled")).toBeVisible();
    // Links cannot send the Authorization header.
    expect(first.getByRole("link", { name: `Download: ${NAME}` })).toHaveAttribute(
      "href",
      `/api/admin/backups/${NAME}?token=mock-token`,
    );
    expect(first.getByRole("button", { name: `Restore: ${NAME}` })).toBeEnabled();
    expect(second.getByText("Damaged or made by a newer version")).toBeVisible();
    expect(second.getByText("5.0 MB")).toBeVisible();
    expect(second.getByRole("button", { name: "Restore: broken.zip" })).toBeDisabled();
    expect(screen.getByText("Free disk space: 50.0 GB")).toBeVisible();
    expect(screen.getByText(/contains passwords and keys/)).toBeVisible();
  });

  it("makes a backup with the chosen contents and shows the progress until it is ready", async () => {
    let requested: unknown;
    server.use(
      http.post("/api/admin/backups", async ({ request }) => {
        requested = await request.json();
        seedBackups({ running: { started_at: "2026-03-02T03:00:00Z", bytes: 3 * 1024 ** 2 } });
        return new HttpResponse(null, { status: 202 });
      }),
    );
    const user = await open();
    await user.click(screen.getByRole("button", { name: "Back up now" }));
    const dialog = within(await screen.findByRole("dialog"));
    await user.click(dialog.getByRole("checkbox", { name: "Music files" }));
    await user.click(dialog.getByRole("button", { name: "Start" }));
    expect(await screen.findByText("Making a backup… 3.0 MB written so far")).toBeVisible();
    expect(requested).toEqual({ include_music: true, include_recordings: false });
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(screen.getByRole("button", { name: "Back up now" })).toBeDisabled();

    seedBackups({ running: null, last_run: run({}), backups: [fakeBackup()] });
    expect(await screen.findByText("The backup is ready.")).toBeVisible();
    expect(screen.getByRole("button", { name: `Restore: ${NAME}` })).toBeEnabled();
  });

  it("restores only after a confirmation and waits until the server is back", async () => {
    seedBackups({ backups: [fakeBackup()], last_restore: run({ id: "earlier" }) });
    const user = await open();
    await user.click(screen.getByRole("button", { name: `Restore: ${NAME}` }));
    const dialog = within(await screen.findByRole("dialog"));
    expect(dialog.getByText(/All data is replaced/)).toBeVisible();
    expect(dialog.getByText(/contains no music files/)).toBeVisible();
    const confirm = dialog.getByRole("button", { name: "Restore" });
    expect(confirm).toBeDisabled();
    await user.click(dialog.getByRole("checkbox"));
    await user.click(confirm);
    expect(await screen.findByRole("dialog", { name: "Restoring the backup" })).toBeVisible();

    // The old process still answers, then nobody does.
    let answers = 0;
    server.use(
      http.get("/api/admin/backups", () => {
        answers++;
        return HttpResponse.error();
      }),
    );
    await waitFor(() => expect(answers).toBeGreaterThan(0));
    expect(screen.getByRole("dialog", { name: "Restoring the backup" })).toBeVisible();

    server.resetHandlers();
    setupAuth();
    seedBackups({ last_restore: run({ id: "restore-1" }) });
    expect(await screen.findByText("The backup was restored.")).toBeVisible();
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  }, 15_000);

  it("explains failures by their code, never with the text of the server", async () => {
    seedBackups({
      last_run: run({ id: "r", state: "failed", error: "57 MiB needed", error_code: "BACKUP_NO_SPACE" }),
      last_restore: run({ state: "failed", error: "zip: bad", error_code: "BACKUP_INVALID" }),
    });
    await open();
    const [restore, backup] = screen.getAllByRole("alert").filter((alert) => /failed/.test(alert.textContent ?? ""));
    expect(restore).toHaveTextContent(/Restoring surcast-.* failed .* Nothing was changed\. The file is damaged/);
    expect(backup).toHaveTextContent(/The last backup failed .* not enough free disk space/);
    expect(screen.queryByText(/57 MiB|zip: bad/)).not.toBeInTheDocument();
  });

  it("does not claim that nothing changed when only the files failed", async () => {
    seedBackups({ last_restore: run({ state: "failed", error: "x", error_code: "BACKUP_FILES_INCOMPLETE" }) });
    await open();
    expect(screen.getByText(/The database was restored, but some files/)).toBeVisible();
    expect(screen.queryByText(/Nothing was changed/)).not.toBeInTheDocument();
  });

  it("saves the schedule and refuses unusable values", async () => {
    let saved: unknown;
    server.use(
      http.put("/api/admin/backups/settings", async ({ request }) => {
        const settings = (await request.json()) as BackupSettings;
        saved = settings;
        seedBackups({ settings, next_run_at: "2026-03-03T03:00:00Z" });
        return HttpResponse.json(settings);
      }),
    );
    const user = await open();
    const save = screen.getByRole("button", { name: "Save" });
    expect(save).toBeDisabled();
    await user.click(screen.getByRole("switch", { name: "Make backups automatically" }));
    await user.click(screen.getByRole("button", { name: "Sun" }));
    await user.click(screen.getByRole("button", { name: "Mon" }));
    const keep = screen.getByRole("spinbutton", { name: "Number of backups to keep" });
    await user.clear(keep);
    expect(save).toBeDisabled();
    await user.type(keep, "1001");
    expect(screen.getByText("Enter a whole number from 0 to 1000")).toBeVisible();
    expect(save).toBeDisabled();
    await user.clear(keep);
    await user.type(keep, "0");
    await user.click(save);
    expect(await screen.findByText(/Next backup: /)).toBeVisible();
    expect(saved).toEqual({
      enabled: true,
      days: [0, 6],
      time: "04:00:00",
      keep_count: 0,
      include_music: false,
      include_recordings: false,
    });
  });

  it("deletes after a question and uploads under a name the server accepts", async () => {
    seedBackups({ backups: [fakeBackup()] });
    const user = await open();
    await user.click(screen.getByRole("button", { name: `Delete: ${NAME}` }));
    await user.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Delete" }));
    expect(await screen.findByText("There are no backups yet.")).toBeVisible();

    await user.upload(
      screen.getByLabelText("Upload a backup", { selector: "input" }),
      new File(["x"], "Kopia (1).zip"),
    );
    expect(await screen.findByText("Kopia-1.zip")).toBeVisible();
  });

  it("reports a refused upload", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    server.use(
      http.post("/api/admin/backups/upload", () =>
        HttpResponse.json({ code: "BACKUP_TOO_NEW", error: "schema 99" }, { status: 400 }),
      ),
    );
    const user = await open();
    await user.upload(screen.getByLabelText("Upload a backup", { selector: "input" }), new File(["x"], "a.zip"));
    expect(await screen.findByText(/made by a newer version of Surcast/)).toBeVisible();
    await waitFor(() => expect(screen.queryByRole("status")).not.toBeInTheDocument());
  });
});

it("turns any file name into one the server accepts", () => {
  expect(uploadName(NAME)).toBe(NAME);
  expect(uploadName("surcast-1 (2).ZIP")).toBe("surcast-1-2.zip");
  expect(uploadName("ą.zip")).toBe("backup.zip");
  expect(uploadName(`${"a".repeat(300)}.zip`)).toHaveLength(100);
});

it("describes an age in its largest unit", () => {
  const now = Date.parse("2026-03-10T12:00:00Z");
  expect(formatAge("2026-03-10T11:59:30Z", "en", now)).toBe("this minute");
  expect(formatAge("2026-03-10T09:30:00Z", "en", now)).toBe("2 hours ago");
  expect(formatAge("2026-03-09T11:00:00Z", "en", now)).toBe("yesterday");
  expect(formatAge("2026-03-03T12:00:00Z", "en", now)).toBe("7 days ago");
});
