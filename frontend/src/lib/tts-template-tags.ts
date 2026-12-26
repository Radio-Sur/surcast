import type { ParseKeys } from "i18next";
import type { TtsTemplateKind } from "@/types/tts";

export type TtsKey = ParseKeys<"tts">;

export interface TemplateTag {
  /** Path in the render context, or the opening of a block helper. */
  path: string;
  description: TtsKey;
  /** Known only right before airtime, so it rules out pregeneration. */
  live?: boolean;
  /** A list of songs, readable only in `{{#each}}`. */
  list?: boolean;
  /** Value in the preview, which uses made-up songs. */
  sample?: string;
  /** Handlebars text to insert when it is not just `{{path}}`. */
  snippet?: string;
}

interface TagGroup {
  id: string;
  title: TtsKey;
  tags: TemplateTag[];
  /** Handlebars syntax with no counterpart in the script context. */
  handlebarsOnly?: boolean;
}

function songTags(song: "prev" | "next", sample: Record<string, string>): TemplateTag[] {
  return (
    [
      ["title", "tag_song_title"],
      ["artist", "tag_song_artist"],
      ["album", "tag_song_album"],
      ["duration", "tag_song_duration"],
      ["file_name", "tag_song_file_name"],
      ["position", "tag_song_position"],
      ["countdown", "tag_song_countdown"],
    ] as const
  ).map(([field, description]) => ({ path: `${song}.${field}`, description, sample: sample[field] }));
}

const NEXT_SAMPLE = {
  title: "Glass & Gold",
  artist: "The Northern Line",
  album: "Departures",
  duration: "243",
  file_name: "The Northern Line - Glass & Gold",
  position: "3",
  countdown: "3",
};
const PREV_SAMPLE = {
  title: "Slow Tide",
  artist: "Marta Wolna",
  album: "Coastline",
  duration: "187",
  file_name: "Marta Wolna - Slow Tide",
  position: "2",
  countdown: "4",
};

export const TAG_GROUPS: TagGroup[] = [
  { id: "next", title: "group_next", tags: songTags("next", NEXT_SAMPLE) },
  { id: "prev", title: "group_prev", tags: songTags("prev", PREV_SAMPLE) },
  {
    id: "upcoming",
    title: "group_upcoming",
    tags: [
      {
        path: "upcoming",
        description: "tag_upcoming",
        list: true,
        live: true,
        snippet: "{{#each upcoming}}{{this.artist}}, {{this.title}}. {{/each}}",
      },
    ],
  },
  {
    id: "playlist",
    title: "group_playlist",
    tags: [
      { path: "playlist.name", description: "tag_playlist_name", sample: "Top 5" },
      { path: "playlist.description", description: "tag_playlist_description", sample: "Chart of the week" },
      { path: "playlist.count", description: "tag_playlist_count", sample: "5" },
      {
        path: "playlist.songs",
        description: "tag_playlist_songs",
        list: true,
        snippet: "{{#each playlist.songs}}{{this.artist}}, {{this.title}}. {{/each}}",
      },
    ],
  },
  {
    id: "station",
    title: "group_station",
    tags: [
      { path: "station.name", description: "tag_station_name", sample: "Radio Surcast" },
      { path: "station.description", description: "tag_station_description", sample: "Music around the clock" },
    ],
  },
  {
    id: "clock",
    title: "group_clock",
    tags: [
      { path: "time", description: "tag_time", live: true },
      { path: "hour", description: "tag_hour", live: true },
      { path: "minute", description: "tag_minute", live: true },
      { path: "date", description: "tag_date", live: true },
      { path: "day", description: "tag_day", live: true },
      { path: "month", description: "tag_month", live: true },
      { path: "year", description: "tag_year", live: true },
      { path: "weekday", description: "tag_weekday", live: true },
    ],
  },
  {
    id: "listeners",
    title: "group_listeners",
    tags: [{ path: "listeners", description: "tag_listeners", live: true, sample: "128" }],
  },
  {
    id: "logic",
    title: "group_logic",
    handlebarsOnly: true,
    tags: [
      { path: "#if next", description: "tag_if", snippet: "{{#if next}}{{next.title}}{{/if}}" },
      {
        path: "#each playlist.songs",
        description: "tag_each",
        snippet: "{{#each playlist.songs}}{{this.title}}. {{/each}}",
      },
    ],
  },
];

/** `next.title` as shown in the panel: `{{next.title}}` or `context["next"]["title"]`. */
export function tagLabel(kind: TtsTemplateKind, tag: TemplateTag): string {
  if (kind === "handlebars") return `{{${tag.path}}}`;
  return `context${tag.path
    .split(".")
    .map((key) => `["${key}"]`)
    .join("")}`;
}

export function tagInsertion(kind: TtsTemplateKind, tag: TemplateTag): string {
  return kind === "handlebars" && tag.snippet ? tag.snippet : tagLabel(kind, tag);
}

export function exampleScript(text: {
  songComment: string;
  fetchComment: string;
  printComment: string;
  sayHeadline: string;
  sayNext: string;
}): string {
  return `import requests
from bs4 import BeautifulSoup

# ${text.songComment}
song = context.get("next")

# ${text.fetchComment}
response = requests.get("https://news.ycombinator.com/", timeout=10)
response.raise_for_status()
page = BeautifulSoup(response.text, "html.parser")
headline = page.select_one(".titleline a").get_text(strip=True)

# ${text.printComment}
print(f"${text.sayHeadline}: {headline}.")
if song:
    print(f"${text.sayNext}: {song['artist']}, {song['title']}.")
`;
}
