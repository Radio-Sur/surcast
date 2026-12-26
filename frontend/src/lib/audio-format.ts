import type { AudioFormat, FormatOption } from "@/types/mounts";

/** Proper names, the same in every language. */
export const FORMAT_NAMES: Record<AudioFormat, string> = {
  mp3: "MP3",
  aac: "AAC",
  vorbis: "Ogg Vorbis",
  opus: "Ogg Opus",
  flac: "FLAC",
};

/** The offered value closest to the wanted one; the wanted one if there is no choice. */
export function closest(offered: number[], wanted: number) {
  return offered.length === 0
    ? wanted
    : offered.reduce((best, value) => (Math.abs(value - wanted) < Math.abs(best - wanted) ? value : best));
}

export function isLossless(options: FormatOption[], format: AudioFormat) {
  return options.find((option) => option.format === format)?.bitrates.length === 0;
}
