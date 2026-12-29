import { describe, expect, it } from "vitest";
import {
  type Choice,
  initialChoice,
  isWhole,
  mediaAmount,
  type StationChoice,
  summarize,
  toSelection,
} from "../selection";
import { fakeContents, fakePlaylist, fakeStation, NO_MEDIA } from "./fake-contents";

const MB = 1024 ** 2;
const contents = fakeContents();
const [rock, jazz] = contents.stations;

/** The initial choice with changes to the first station. */
function choose(change: Partial<StationChoice>, from = contents): Choice {
  const initial = initialChoice(from);
  return { ...initial, stations: { ...initial.stations, [rock.id]: { ...initial.stations[rock.id], ...change } } };
}

const firstStation = (change: Partial<StationChoice>) => toSelection(contents, choose(change)).stations[0];

describe("toSelection", () => {
  it("takes everything there is at first, except the settings of the server", () => {
    expect(toSelection(contents, initialChoice(contents))).toEqual({
      accounts: true,
      settings: false,
      stations: [
        {
          id: 1,
          media: { mode: "all" },
          playlists: [11, 12, 13],
          settings: true,
          streamers: true,
          recordings: true,
          webhooks: true,
          history: true,
        },
        {
          id: 2,
          media: { mode: "all" },
          playlists: [],
          settings: true,
          streamers: false,
          recordings: false,
          webhooks: false,
          history: false,
        },
      ],
    });
  });

  it("leaves out stations that are not chosen and accounts that do not exist", () => {
    expect(toSelection(contents, choose({ chosen: false })).stations.map(({ id }) => id)).toEqual([jazz.id]);
    expect(initialChoice(fakeContents({ accounts: 0, roles: 0 })).accounts).toBe(false);
  });

  it("never names playlists that cannot be imported", () => {
    expect(firstStation({ playlists: new Set([15, 14, 11]) }).playlists).toEqual([11]);
  });

  it("names folders in the folder mode only, and takes no files without a folder", () => {
    const folders = new Set(["Old", ""]);
    expect(firstStation({ media: "folders", folders }).media).toEqual({ mode: "folders", folders: ["", "Old"] });
    expect(firstStation({ media: "playlists", folders }).media).toEqual({ mode: "playlists" });
    expect(firstStation({ media: "folders", folders: new Set() }).media).toEqual({ mode: "none" });
  });

  it("asks for no files when the archive has none", () => {
    const bare = fakeContents({ stations: [fakeStation({ media: NO_MEDIA })] });
    expect(toSelection(bare, initialChoice(bare)).stations[0].media).toEqual({ mode: "none" });
  });
});

describe("summarize", () => {
  it("adds up chosen stations with their songs and recordings", () => {
    expect(summarize(contents, initialChoice(contents))).toEqual({ stations: 2, songs: 6, bytes: 9 * MB, exact: true });
    expect(summarize(contents, choose({ media: "folders", folders: new Set(["Old"]), recordings: false }))).toEqual({
      stations: 2,
      songs: 4,
      bytes: 4 * MB,
      exact: true,
    });
    expect(summarize(contents, choose({ chosen: false }))).toEqual({ stations: 1, songs: 1, bytes: MB, exact: true });
  });

  it("knows only limits when the songs come from playlists", () => {
    expect(summarize(contents, choose({ media: "playlists" }))).toEqual({
      stations: 2,
      songs: 4,
      bytes: 4 * MB,
      exact: false,
    });
  });

  it("does not count songs of overlapping playlists beyond the files there are", () => {
    const station = fakeStation({ playlists: [fakePlaylist({ items: 4 }), fakePlaylist({ id: 16, items: 4 })] });
    const choice = initialChoice(fakeContents({ stations: [station] })).stations[station.id];
    expect(mediaAmount(station, { ...choice, media: "playlists" }).songs).toBe(5);
  });
});

describe("isWhole", () => {
  const whole = (change: Partial<StationChoice>) => isWhole(rock, choose(change).stations[rock.id]);

  it("tells a part from everything that can be imported", () => {
    expect(whole({})).toBe(true);
    expect(whole({ media: "folders" })).toBe(true);
    expect(whole({ media: "folders", folders: new Set(["Old"]) })).toBe(false);
    expect(whole({ media: "none" })).toBe(false);
    expect(whole({ playlists: new Set([11]) })).toBe(false);
    expect(whole({ webhooks: false })).toBe(false);
  });

  it("does not miss what the archive does not have", () => {
    expect(isWhole(jazz, initialChoice(contents).stations[jazz.id])).toBe(true);
    const bare = fakeStation({ media: NO_MEDIA });
    expect(isWhole(bare, initialChoice(fakeContents({ stations: [bare] })).stations[bare.id])).toBe(true);
  });
});
