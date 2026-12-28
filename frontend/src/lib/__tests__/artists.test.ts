import { describe, expect, it } from "vitest";
import { countSongsByArtist, withArtist, withRenamedArtist } from "@/lib/artists";

describe("lists of artists", () => {
  it("appends a name whole and each artist once", () => {
    expect(withArtist(["A"], " Earth, Wind & Fire ")).toEqual(["A", "Earth, Wind & Fire"]);
    const names = ["Hi-Lo"];
    expect(withArtist(names, "HI-LO")).toBe(names);
    expect(withArtist(names, "  ")).toBe(names);
  });

  it("renames in place, also only the case, and joins two entries of one artist", () => {
    expect(withRenamedArtist(["A", "hi-lo", "B"], "hi-lo", "Hi-Lo")).toEqual(["A", "Hi-Lo", "B"]);
    expect(withRenamedArtist(["A", "B", "C"], "C", "a")).toEqual(["B", "a"]);
    const names = ["A"];
    expect(withRenamedArtist(names, "A", " ")).toBe(names);
  });

  it("counts a song for each artist, whatever the case, and songs without any", () => {
    const counts = countSongsByArtist([{ artists: ["A", "B"] }, { artists: ["b"] }, { artists: [] }]);
    expect(Object.fromEntries(counts)).toEqual({ a: 1, b: 2, "": 1 });
  });
});
