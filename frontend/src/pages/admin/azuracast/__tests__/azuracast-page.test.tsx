import { useQuery } from "@tanstack/react-query";
import { configure } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import en from "@/i18n/en/azuracast.json";
import pl from "@/i18n/pl/azuracast.json";
import { uploadName } from "@/lib/services/azuracast";
import { fakeArchive, fakeProgress, fakeReport, seedAzuracast } from "@/mocks/handlers/azuracast";
import { server } from "@/mocks/server";
import { AdminAzuracastPage } from "@/pages/admin/azuracast";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import {
  AZURACAST_NOTICES,
  type AzuracastContents,
  type AzuracastNotice,
  type AzuracastSelection,
} from "@/types/azuracast";

configure({ asyncUtilTimeout: 5000 });

const { SELECTION } = vi.hoisted(() => ({ SELECTION: { accounts: true, settings: false, stations: [] } }));

vi.mock("@/pages/admin/azuracast/selection-form", () => ({
  SelectionForm: ({
    contents,
    pending,
    onSubmit,
  }: {
    contents: AzuracastContents;
    pending: boolean;
    onSubmit: (selection: AzuracastSelection) => void;
  }) => (
    <>
      <p>Accounts in the archive: {contents.accounts}</p>
      <button type="button" disabled={pending} onClick={() => onSubmit(SELECTION)}>
        Import
      </button>
    </>
  ),
}));

const NAME = "azuracast.zip";
const GIB = 1024 ** 3;

beforeEach(async () => {
  await i18n.changeLanguage("en");
  setupAuth();
});

async function open() {
  render(<AdminAzuracastPage />);
  await screen.findByRole("heading", { name: i18n.t("azuracast:list_title") });
  return userEvent.setup();
}

const chooseButton = (name = NAME) => screen.getByRole("button", { name: `Choose what to import: ${name}` });
const uploadInput = () => screen.getByLabelText("Upload an archive", { selector: "input" });
const listItems = () => screen.getAllByRole("listitem").map((item) => item.textContent);

const notice = (code: AzuracastNotice["code"], rest: Partial<AzuracastNotice> = {}): AzuracastNotice => ({
  code,
  station: "Rock",
  name: null,
  count: null,
  ...rest,
});

describe("Archives", () => {
  it("uploads one under a name the server accepts and offers it once it was read", async () => {
    const user = await open();
    expect(screen.getByText(/copied to this folder on the server: \/data\/backups\/azuracast/)).toBeVisible();
    await user.upload(uploadInput(), new File(["x"], "Kopia (1).tar.gz"));
    expect(await screen.findByText("Kopia-1.tar.gz")).toBeVisible();
    expect(screen.getByText("Being read")).toBeVisible();
    expect(chooseButton("Kopia-1.tar.gz")).toBeDisabled();

    seedAzuracast({ archives: [fakeArchive({ file_name: "Kopia-1.tar.gz" })] });
    expect(await screen.findByText("Ready")).toBeVisible();
    expect(chooseButton("Kopia-1.tar.gz")).toBeEnabled();
  });

  it("refuses other files without sending them", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const requested = vi.fn();
    server.use(
      http.post("/api/admin/azuracast/upload", () => {
        requested();
        return new HttpResponse(null, { status: 500 });
      }),
    );
    await open();
    // Every file dialog lets people choose "all files".
    await userEvent.setup({ applyAccept: false }).upload(uploadInput(), new File(["x"], "backup.rar"));
    expect(await screen.findByText(/The file name must end in \.zip, \.tar\.gz/)).toBeVisible();
    expect(requested).not.toHaveBeenCalled();
    await waitFor(() => expect(uploadInput()).toBeEnabled());
  });

  it("says why one cannot be used, never with the text of the server", async () => {
    seedAzuracast({
      archives: [fakeArchive({ state: "unusable", error: "no table", error_code: "AZURACAST_TOO_OLD" })],
    });
    await open();
    expect(screen.getByText("Cannot be used")).toBeVisible();
    expect(screen.getByText(/from before November 2020/)).toBeVisible();
    expect(screen.queryByText(/no table/)).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Choose what to import/ })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: `Delete: ${NAME}` })).toBeEnabled();
  });

  it("deletes one after a question that mentions the passwords", async () => {
    seedAzuracast({ archives: [fakeArchive()] });
    const user = await open();
    await user.click(screen.getByRole("button", { name: `Delete: ${NAME}` }));
    const dialog = within(await screen.findByRole("dialog"));
    expect(dialog.getByText(/contains passwords/)).toBeVisible();
    await user.click(dialog.getByRole("button", { name: "Delete" }));
    expect(await screen.findByText("There are no archives yet.")).toBeVisible();
  });
});

describe("Import", () => {
  it("starts with the choice, shows the progress and refreshes the panel at the end", async () => {
    seedAzuracast({ archives: [fakeArchive()] });
    let requested: unknown;
    server.use(
      http.post("/api/admin/azuracast/:name/import", async ({ request, params }) => {
        requested = { name: params.name, selection: await request.json() };
        seedAzuracast({ running: fakeProgress() });
        return HttpResponse.json({ id: "import-1" }, { status: 202 });
      }),
    );
    const loadSongs = vi.fn(() => Promise.resolve([]));
    function OtherData() {
      useQuery({ queryKey: ["songs"], queryFn: loadSongs, staleTime: Number.POSITIVE_INFINITY });
      return null;
    }
    render(
      <>
        <OtherData />
        <AdminAzuracastPage />
      </>,
    );
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: `Choose what to import: ${NAME}` }));
    expect(await screen.findByText("Accounts in the archive: 2")).toBeVisible();
    expect(screen.getByRole("heading", { name: `Import from ${NAME}` })).toHaveFocus();
    await user.click(screen.getByRole("button", { name: "Import" }));

    expect(await screen.findByText("Reading the data of AzuraCast…")).toBeVisible();
    expect(requested).toEqual({ name: NAME, selection: SELECTION });
    expect(screen.getByRole("progressbar")).not.toHaveAttribute("aria-valuenow");
    await waitFor(() => expect(chooseButton()).toBeDisabled());
    expect(screen.getByRole("button", { name: `Delete: ${NAME}` })).toBeDisabled();

    seedAzuracast({ running: fakeProgress({ phase: "files", done: GIB, total: 4 * GIB, current: "rock/song.mp3" }) });
    expect(await screen.findByText("1.0 GB of 4.0 GB")).toBeVisible();
    expect(screen.getByRole("progressbar")).toHaveAttribute("aria-valuenow", "25");
    expect(screen.getByText("rock/song.mp3")).toBeVisible();

    expect(loadSongs).toHaveBeenCalledTimes(1);
    seedAzuracast({ running: fakeProgress({ phase: "statistics", done: 1, total: 2 }) });
    expect(await screen.findByText(/The stations are ready and stay\./)).toBeVisible();
    expect(screen.getByText("50%")).toBeVisible();
    await waitFor(() => expect(loadSongs).toHaveBeenCalledTimes(2));

    seedAzuracast({ running: null, last_import: fakeReport({ stations: [{ id: "s1", name: "Rock" }] }) });
    expect(await screen.findByText("The import is finished.")).toBeVisible();
    expect(screen.getByRole("link", { name: "Rock" })).toHaveAttribute("href", "/stations/s1");
    expect(screen.getByText(/New stations are stopped/)).toBeVisible();
    await waitFor(() => expect(loadSongs).toHaveBeenCalledTimes(3));
    expect(chooseButton()).toBeEnabled();
  });

  it("loads the contents again after a failure", async () => {
    seedAzuracast({ archives: [fakeArchive()] });
    server.use(
      http.get(
        "/api/admin/azuracast/:name/contents",
        () => HttpResponse.json({ code: "AZURACAST_NOT_READY", error: "x" }, { status: 409 }),
        { once: true },
      ),
    );
    const user = await open();
    await user.click(chooseButton());
    expect(await screen.findByText(/The archive is still being read/)).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("Accounts in the archive: 2")).toBeVisible();
  });

  it("is cancelled after a question that says what stays", async () => {
    seedAzuracast({ archives: [fakeArchive()], running: fakeProgress({ phase: "files" }) });
    const user = await open();
    await user.click(screen.getByRole("button", { name: "Cancel the import" }));
    const dialog = within(await screen.findByRole("dialog"));
    expect(dialog.getByText(/Songs that were already added stay in the library/)).toBeVisible();
    await user.click(dialog.getByRole("button", { name: "Cancel the import" }));
    expect(await screen.findByText("Cancelling…")).toBeVisible();
    await waitFor(() => expect(screen.getByRole("button", { name: "Cancel the import" })).toBeDisabled());

    seedAzuracast({ running: null, last_import: fakeReport({ state: "cancelled", counts: { songs: 3 } }) });
    expect(await screen.findByText(/was cancelled\. No stations were added\. Any songs that were added/)).toBeVisible();
    expect(screen.queryByText("The import is finished.")).not.toBeInTheDocument();
  });

  it("only skips statistics once the stations are saved", async () => {
    seedAzuracast({ archives: [fakeArchive()], running: fakeProgress({ phase: "statistics" }) });
    const user = await open();
    expect(screen.queryByRole("button", { name: "Cancel the import" })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Skip the rest of the statistics" }));
    const dialog = within(await screen.findByRole("dialog", { name: "Skip the rest of the statistics?" }));
    expect(dialog.getByText(/The new stations and everything in them stay/)).toBeVisible();
    expect(dialog.queryByText(/No stations will be added/)).not.toBeInTheDocument();
    await user.click(dialog.getByRole("button", { name: "Skip the rest of the statistics" }));
    expect(await screen.findByText("Cancelling…")).toBeVisible();

    seedAzuracast({
      running: null,
      last_import: fakeReport({
        stations: [{ id: "s1", name: "Rock" }],
        notices: [notice("statistics_incomplete")],
      }),
    });
    expect(await screen.findByText("Incomplete statistics")).toBeVisible();
    expect(screen.getByRole("link", { name: "Rock" })).toBeVisible();
    expect(screen.queryByText(/No stations were added/)).not.toBeInTheDocument();
  });
});

describe("Report", () => {
  it("shows what was created and joins equal notices, those of the server first", async () => {
    seedAzuracast({
      last_import: fakeReport({
        counts: { songs: 12, playlists: 1 },
        notices: [
          notice("media_missing", { count: 1200 }),
          notice("jingles_unplayable", { name: "Idents", count: 2 }),
          notice("jingles_unplayable", { name: "Ads", count: 1 }),
          notice("playlist_remote", { name: "Charts" }),
          notice("playlist_remote", { name: "News" }),
          notice("jingle_weight", { name: "Idents", count: 5 }),
          notice("jingle_weight", { name: "Ads", count: 1 }),
          notice("audio_processing", { name: "stereo_tool" }),
          notice("api_keys", { station: null, count: 1 }),
        ],
      }),
    });
    await open();
    expect(screen.getAllByRole("heading", { level: 4 }).map((heading) => heading.textContent)).toEqual([
      "Import from AzuraCast",
      "Server",
      "Rock",
    ]);
    expect(listItems()).toEqual([
      "12 new songs",
      "1 playlist",
      expect.stringMatching(/^1 API key – /),
      expect.stringMatching(/^1,200 songs without a file – /),
      expect.stringMatching(/^3 jingle files that cannot be played: Idents \(2\), Ads \(1\) – /),
      expect.stringMatching(/^Remote playlists: Charts, News – /),
      // How often they play, which must not be added up.
      expect.stringMatching(
        /^Jingles that were mixed in by weight: Idents \(after every 5 songs\), Ads \(after every song\) – /,
      ),
      expect.stringMatching(/^Audio processing: Stereo Tool – /),
    ]);
  });

  it.each([
    [1, "1 nowy utwór", /^1 utwór bez pliku – /],
    [3, "3 nowe utwory", /^3 utwory bez pliku – /],
    [12, "12 nowych utworów", /^12 utworów bez pliku – /],
  ])("counts %i in Polish", async (count, songs, missing) => {
    await i18n.changeLanguage("pl");
    seedAzuracast({
      last_import: fakeReport({
        counts: { songs: count },
        notices: [
          notice("media_missing", { count }),
          notice("playlist_remote", { name: "Hity" }),
          notice("playlist_remote", { name: "Wieści" }),
        ],
      }),
    });
    await open();
    expect(listItems()).toEqual([
      songs,
      expect.stringMatching(missing),
      expect.stringMatching(/^Zdalne playlisty: Hity, Wieści – /),
    ]);
  });

  it("explains a failure by its code", async () => {
    seedAzuracast({
      last_import: fakeReport({ state: "failed", error: "57 MiB needed", error_code: "AZURACAST_NO_SPACE" }),
    });
    await open();
    expect(screen.getByText(/failed\. There is not enough free disk space on the server\. Nothing was/)).toBeVisible();
    expect(screen.queryByText(/57 MiB/)).not.toBeInTheDocument();
  });

  it("does not claim that nothing was added when the server stopped in the middle", async () => {
    seedAzuracast({
      last_import: fakeReport({ state: "failed", error: "stopped", error_code: "AZURACAST_INTERRUPTED" }),
    });
    await open();
    expect(screen.getByText(/The server stopped before .* Any songs that were added stay/)).toBeVisible();
    expect(screen.queryByText(/Nothing was added/)).not.toBeInTheDocument();
  });

  it("reads well when an import was cancelled before it added anything", async () => {
    seedAzuracast({ last_import: fakeReport({ state: "cancelled", error_code: "AZURACAST_CANCELLED" }) });
    await open();
    expect(screen.getByText("The import of azuracast.zip was cancelled. Nothing was added.")).toBeVisible();
    expect(screen.queryByText("What is different or missing")).not.toBeInTheDocument();
  });

  it.each([
    ["en", en.notices],
    ["pl", pl.notices],
  ])("has a text for every notice in %s", (language, notices) => {
    expect(Object.keys(notices).sort()).toEqual([...AZURACAST_NOTICES].sort());
    const plurals = new Intl.PluralRules(language).resolvedOptions().pluralCategories.map((form) => `title_${form}`);
    for (const [code, texts] of Object.entries<Record<string, string>>(notices)) {
      const counted = Object.keys(texts).some((key) => key.startsWith("title_"));
      const wanted = ["title", "help", ...(counted ? plurals : [])];
      expect(Object.keys(texts).sort(), code).toEqual(wanted.sort());
      expect(Object.values(texts).every(Boolean), code).toBe(true);
    }
  });
});

it("cleans the names of archives and keeps their double endings", () => {
  expect(uploadName("azuracast_backup-2026.zip")).toBe("azuracast_backup-2026.zip");
  expect(uploadName("backup (2).TAR.GZ")).toBe("backup-2.tar.gz");
  expect(uploadName("backup.tar(1).gz")).toBe("backup-1.tar.gz");
  expect(uploadName("kopia ż.tzst")).toBe("kopia.tzst");
  expect(uploadName("ą.tgz")).toBe("azuracast.tgz");
  expect(uploadName(`${"a".repeat(300)}.tar.zst`)).toHaveLength(100);
  expect(uploadName("backup.rar")).toBeUndefined();
  expect(uploadName("db.sql.gz")).toBeUndefined();
});
