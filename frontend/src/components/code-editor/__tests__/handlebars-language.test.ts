import { describe, expect, it } from "vitest";
import {
  completeHandlebars,
  fitTag,
  hoverHandlebars,
  templateProblem,
} from "@/components/code-editor/handlebars-language";

/** `^` marks the cursor. */
function complete(template: string) {
  const [before, after] = template.split("^");
  return completeHandlebars(before, after);
}

function labels(template: string) {
  return complete(template).map((item) => item.label);
}

/** The template after accepting a suggestion, with `$0` where the cursor lands. */
function accept(template: string, label: string) {
  const [before, after] = template.split("^");
  const item = completeHandlebars(before, after).find((candidate) => candidate.label === label);
  if (!item) throw new Error(`no suggestion ${label}`);
  const inserted = item.insertText.replace(/\$\{\d:([^}]*)\}/g, "$1");
  return before.slice(0, before.length - item.replaceLength) + inserted + after;
}

const SONG_FIELDS = ["title", "artist", "artists", "album", "duration", "file_name", "position", "countdown"];

describe("completeHandlebars", () => {
  it("stays silent outside tags, in comments and in strings", () => {
    expect(complete("Now ^")).toEqual([]);
    expect(complete("{{next.title}} plays ^")).toEqual([]);
    expect(complete("{{!-- {{next.^ --}}")).toEqual([]);
    expect(complete('{{#if (eq next.title "ti^")}}')).toEqual([]);
  });

  it("offers tags and helpers in an empty tag, but no list that cannot be spoken", () => {
    const offered = labels("{{^}}");
    expect(offered).toEqual(expect.arrayContaining(["next", "time", "upper", "#if", "#each upcoming"]));
    expect(offered).not.toContain("upcoming");
    expect(offered).not.toContain("@index");
    expect(offered).not.toContain("../");
  });

  it("offers only the fields of the object before the dot", () => {
    expect(labels("{{next.^}}")).toEqual(SONG_FIELDS);
    expect(labels("{{station.na^}}")).toEqual(["name", "description"]);
    expect(labels("{{unknown.^}}")).toEqual([]);
  });

  it("marks values known only right before airtime", () => {
    const live = complete("{{^}}").filter((item) => item.live && item.kind === "field");
    expect(live.map((item) => item.label)).toEqual(expect.arrayContaining(["time", "weekday", "listeners"]));
    expect(complete("{{#each upcoming}}{{^}}").find((item) => item.label === "title")?.live).toBe(true);
    expect(complete("{{#each playlist.songs}}{{^}}").find((item) => item.label === "title")?.live).toBe(false);
  });

  it("keeps the braces balanced", () => {
    expect(accept("{{next.ti^}}", "title")).toBe("{{next.title}}");
    expect(accept("{{next.ti^", "title")).toBe("{{next.title}}");
    expect(accept("{{next.ti^ and {{time}}", "title")).toBe("{{next.title}} and {{time}}");
    expect(accept("{{next.ti^}", "title")).toBe("{{next.title}}");
    expect(accept("{{{next.ti^}}}", "title")).toBe("{{{next.title}}}");
    expect(accept("{{ne^}}", "next")).toBe("{{next.}}");
  });

  it("inserts a block with its closing tag", () => {
    expect(accept("{{#^}}", "#each upcoming")).toBe("{{#each upcoming}}$0{{/each}}");
    expect(accept("{{#i^", "#if")).toBe("{{#if next}}$0{{/if}}");
    expect(accept("{{^}}", "#with prev")).toBe("{{#with prev}}$0{{/with}}");
    expect(accept("{{#^ next}}", "#if")).toBe("{{#if  next}}");
  });

  it("closes the innermost open block", () => {
    expect(labels("{{#if next}}{{#each upcoming}}{{title}}{{/^}}")).toEqual(["/each"]);
    expect(accept("{{#if next}}{{#each upcoming}}{{/each}}{{/^", "/if")).toMatch(/\{\{\/if\}\}$/);
    expect(labels("{{/^}}")).toEqual([]);
  });

  it("follows the scope of loops and with", () => {
    const inLoop = labels("{{#each playlist.songs}}{{^}}");
    expect(inLoop).toEqual(expect.arrayContaining([...SONG_FIELDS, "@index", "@first", "@last", "../"]));
    expect(inLoop).not.toContain("station");
    expect(inLoop.filter((label) => label.startsWith("#each"))).toEqual(["#each artists"]);
    expect(labels("{{#each playlist.songs}}{{../^}}")).toContain("station");

    expect(labels("{{#with prev}}{{^}}")).toEqual(expect.arrayContaining(["title", "../"]));
    expect(labels("{{#with prev}}{{^}}")).not.toContain("@index");
    expect(labels("{{#with prev}}{{else}}{{^}}")).toContain("station");
    expect(labels("{{#with prev}}{{/with}}{{^}}")).toContain("station");
    expect(accept("{{#with prev}}{{^}}", "#each ../upcoming")).toBe("{{#with prev}}{{#each ../upcoming}}$0{{/each}}");
  });

  it("completes names introduced by a block", () => {
    expect(labels("{{#each upcoming as |song i|}}{{^}}")).toEqual(expect.arrayContaining(["song", "i"]));
    expect(labels("{{#each upcoming as |song|}}{{#if song.^}}")).toEqual(SONG_FIELDS);
    expect(labels("{{#each upcoming ^}}")).toEqual(["as |song|"]);
  });

  it("offers arguments that suit the helper", () => {
    expect(labels("{{#each ^}}")).toEqual(["next", "prev", "upcoming", "playlist"]);
    expect(labels("{{#each playlist.^}}")).toEqual(["songs"]);
    expect(labels("{{#with ^}}")).toEqual(["next", "prev", "playlist", "station"]);
    expect(labels("{{#if (^)}}")).toEqual(expect.arrayContaining(["eq", "not", "and", "upper"]));
    expect(labels("{{#if (gt listeners ^)}}")).toContain("next");
    expect(labels("{{#if (gt listeners 5 ^)}}")).toEqual([]);
    expect(labels("{{#if (gt (len upcoming) ^)}}")).toContain("listeners");
    expect(labels("{{next.title ^}}")).toEqual([]);
  });

  it("completes the artists of a song", () => {
    expect(accept("{{next.arti^}}", "artists")).toBe("{{next.artists.}}");
    expect(labels("{{next.artists.^}}")).toEqual(["[0]"]);
    expect(accept("{{next.artists.^", "[0]")).toBe("{{next.artists.[0]}}");
    expect(labels("{{#each next.^}}")).toEqual(["artists"]);
    expect(accept("{{#each next.^}}", "artists")).toBe("{{#each next.artists}}");
    expect(labels("{{#if next.^}}")).toContain("artists");
    expect(labels("{{#each next.artists ^}}")).toEqual(["as |name|"]);
    expect(accept("{{^}}", "#each next.artists")).toBe("{{#each next.artists}}$0{{/each}}");
  });

  it("knows that an artist in a loop is a text", () => {
    const inArtists = labels("{{#each next.artists}}{{^}}");
    expect(inArtists).toEqual(expect.arrayContaining(["this", "@index", "@first", "@last", "../"]));
    for (const label of ["title", "next", "artists"]) expect(inArtists).not.toContain(label);
    expect(inArtists.some((label) => label.startsWith("#each"))).toBe(false);
    expect(labels("{{#each next.artists}}{{this.^}}")).toEqual([]);
    expect(labels("{{#each next.artists}}{{#each ^}}")).not.toContain("this");
    expect(labels("{{#each next.artists as |name|}}{{^}}")).toContain("name");
    expect(labels("{{#each next.artists}}{{else}}{{^}}")).toContain("next");

    const nested = "{{#each upcoming}}{{#each artists}}";
    expect(complete(`${nested}{{^}}`).find((item) => item.label === "this")?.live).toBe(true);
    expect(labels(`${nested}{{../^}}`)).toEqual(expect.arrayContaining(["title", "../"]));
    expect(labels(`${nested}{{/each}}{{^}}`)).toEqual(expect.arrayContaining(["title", "#each artists"]));
    expect(labels("{{#each upcoming}}{{#each ^}}")).toEqual(["artists", "../", "../next.artists"]);
  });

  it("completes a call of join", () => {
    expect(complete("{{jo^}}").find((item) => item.label === "join")).toMatchObject({
      kind: "helper",
      description: "helper_join",
      insertText: "join ",
    });
    expect(labels("{{join ^}}")).toEqual(["next", "prev"]);
    expect(accept("{{join ne^}}", "next")).toBe("{{join next.}}");
    expect(labels("{{join next.^}}")).toEqual(["artists"]);
    expect(labels("{{join next.artists ^}}")).toEqual(['", "']);
    expect(labels('{{join next.artists ", " ^}}')).toEqual(['" & "']);
    expect(labels('{{join next.artists ", " " and " ^}}')).toEqual([]);
    expect(labels("{{#each playlist.songs}}{{join ^}}")).toEqual(["artists", "../"]);
  });
});

describe("hoverHandlebars", () => {
  const hover = (template: string) => hoverHandlebars(template.replace("^", ""), template.indexOf("^"));

  it("describes the part of the tag under the pointer", () => {
    expect(hover("Now {{next.ti^tle}}")).toEqual({
      start: 6,
      end: 16,
      label: "next.title",
      description: "tag_song_title",
      live: false,
      sample: "Glass & Gold",
    });
    expect(hover("{{ne^xt.title}}")).toMatchObject({ label: "next", description: "group_next" });
    expect(hover("{{ti^me}}")).toMatchObject({ label: "time", live: true });
  });

  it("knows scopes, helpers and plain text", () => {
    expect(hover("{{#each upcoming}}{{ti^tle}}{{/each}}")).toMatchObject({ description: "tag_song_title", live: true });
    expect(hover("{{ti^tle}}")).toBeNull();
    expect(hover("{{#ea^ch upcoming}}")).toMatchObject({ label: "each", description: "block_each" });
    expect(hover("{{#if next}}{{/i^f}}")).toMatchObject({ label: "if" });
    expect(hover("the ti^me")).toBeNull();
    expect(hover('{{jo^in next.artists ", "}}')).toMatchObject({ label: "join", description: "helper_join" });
    expect(hover("{{#each next.arti^sts}}")).toMatchObject({
      label: "next.artists",
      description: "tag_song_artists",
      sample: "The Northern Line, Ada Blum",
    });
    expect(hover("{{#each next.artists}}{{th^is}}")).toMatchObject({ description: "tag_listed_artist", live: false });
  });
});

describe("fitTag", () => {
  it("does not double the braces around the cursor", () => {
    expect(fitTag("{{next.title}}", "Now: ", " end")).toBe("{{next.title}}");
    expect(fitTag("{{next.title}}", "Now: {{", "}} end")).toBe("next.title");
    expect(fitTag("{{next.title}}", "Now: {{", " end")).toBe("next.title}}");
    expect(fitTag("{{#if next}}{{/if}}", "Now: ", "")).toBe("{{#if next}}{{/if}}");
  });
});

describe("templateProblem", () => {
  it("marks the tag named by the error", () => {
    expect(templateProblem('line 2, column 2: unknown tag "nxt"', "Ok\n {{nxt}} now")).toEqual({
      line: 2,
      column: 2,
      end_line: 2,
      end_column: 9,
      message: 'unknown tag "nxt"',
    });
  });

  it("falls back to the start for errors without a place", () => {
    expect(templateProblem("too many tags", "text")).toMatchObject({ line: 1, column: 1, message: "too many tags" });
  });
});
