import Box from "@mui/material/Box";
import { useTheme } from "@mui/material/styles";
import { type ReactNode, useId } from "react";

const WIDTH = 320;
const HEIGHT = 96;
/** Middle and half height of the program, below the clip. */
const MUSIC_Y = 60;
const MUSIC_HALF = 22;
const CLIP_WIDTH = 90;
/** Length of the fades around the clip. */
const FADE = 12;
const BAR = 5;
/** In the drawing of a bridge: where the first item ends, and how long the second one waits. */
const BOUNDARY = 130;
const WAIT = 56;

interface Section {
  from: number;
  to: number;
  label: string;
  color: string;
}

/** A clip above the program, which is turned down underneath. Not to scale. */
function Drawing({
  sections,
  clip,
  duckDb,
  children,
}: {
  sections: Section[];
  clip: { from: number; to: number; label: string };
  duckDb: number;
  children?: ReactNode;
}) {
  const { palette } = useTheme();
  const clipPath = useId();
  const width = clip.to - clip.from;

  // How loud it sounds: ten decibels less are half as loud.
  const ducked = 2 ** (duckDb / 10);
  const volume = (x: number) => {
    const distance = Math.max(clip.from - x, x - clip.to, 0);
    return ducked + (1 - ducked) * Math.min(distance / FADE, 1);
  };

  return (
    <Box
      component="svg"
      viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
      aria-hidden
      sx={{ display: "block", width: "100%", maxWidth: 480, mx: "auto" }}
    >
      {sections.map(({ from, to, label, color }) => (
        <g key={from} fill={color}>
          {Array.from({ length: Math.floor((to - from) / BAR) }, (_, index) => {
            const x = from + index * BAR;
            const wave = 0.5 + 0.5 * Math.abs(Math.sin(x * 1.7) * Math.cos(x * 0.6));
            const half = Math.max(MUSIC_HALF * wave * volume(x), 0.75);
            return <rect key={x} x={x} y={MUSIC_Y - half} width={BAR - 2} height={half * 2} rx={1} />;
          })}
          <text x={from + 2} y={HEIGHT - 3} fontSize={10} fill={palette.text.secondary}>
            {label}
          </text>
        </g>
      ))}
      {children}
      <clipPath id={clipPath}>
        <rect x={clip.from} y={4} width={Math.max(width - 6, 0)} height={26} />
      </clipPath>
      <rect x={clip.from} y={4} width={width} height={26} rx={6} fill={palette.info.main} />
      <text x={clip.from + 8} y={21} fontSize={11} fill={palette.info.contrastText} clipPath={`url(#${clipPath})`}>
        {clip.label}
      </text>
    </Box>
  );
}

/**
 * Shows where an overlay lies. `at` is where: over the beginning or the end of
 * the highlighted item, or anywhere in it.
 */
export function OverlayPreview({
  at,
  offsetSeconds,
  duckDb,
  clip,
  under,
  neighbour,
}: {
  at: "beginning" | "end" | "anywhere";
  offsetSeconds: number;
  duckDb: number;
  clip: string;
  under: { label: string; short: boolean };
  /** What plays before or after the item underneath. */
  neighbour: string;
}) {
  const { palette } = useTheme();
  const faint = palette.text.disabled;
  const highlight = under.short ? palette.secondary.main : palette.primary.main;
  const item = (from: number, to: number): Section => ({ from, to, label: under.label, color: highlight });
  const other = (from: number, to: number): Section => ({ from, to, label: neighbour, color: faint });

  const sections = {
    beginning: under.short ? [other(0, 64), item(70, 230), other(236, WIDTH)] : [other(0, 64), item(70, WIDTH)],
    end: under.short ? [other(0, 84), item(90, 250), other(256, WIDTH)] : [item(0, 250), other(256, WIDTH)],
    anywhere: [item(0, WIDTH)],
  }[at];
  // Short offsets are the usual ones and have to stay visible beside a minute.
  const shift = Math.sqrt(offsetSeconds / 60) * (under.short ? 65 : 120);
  const from = { beginning: 70 + shift, end: 250 - shift - CLIP_WIDTH, anywhere: 110 }[at];

  return (
    <Drawing sections={sections} clip={{ from, to: from + CLIP_WIDTH, label: clip }} duckDb={duckDb}>
      {at === "anywhere" && (
        <line x1={from} x2={from} y1={0} y2={HEIGHT - 14} stroke={palette.text.primary} strokeDasharray="3 3" />
      )}
    </Drawing>
  );
}

/** Width of a lead. Short ones are the usual ones and have to stay visible beside a minute. */
const leadWidth = (seconds: number) => (seconds === 0 ? 0 : 14 + Math.sqrt(seconds / 60) * 66);

/**
 * Shows how a clip lies over the end of one item and the beginning of the
 * next. A `long` one keeps the next item waiting; a short one ends earlier.
 */
export function BridgePreview({
  long,
  leadInSeconds,
  leadOutSeconds,
  duckDb,
  clip,
  items,
  wait,
}: {
  long: boolean;
  leadInSeconds: number;
  leadOutSeconds: number;
  duckDb: number;
  clip: string;
  items: [string, string];
  /** Names the time in which only the clip is heard. */
  wait: string;
}) {
  const { palette } = useTheme();
  const faint = palette.text.secondary;
  const leadIn = leadWidth(leadInSeconds);
  const leadOut = leadWidth(leadOutSeconds);
  const next = BOUNDARY + (long ? WAIT : 6);
  const from = BOUNDARY - leadIn;
  const to = long ? next + leadOut : from + (leadIn + leadOut) * 0.7;
  const sections = [
    { from: 0, to: BOUNDARY, label: items[0], color: palette.primary.main },
    { from: next, to: WIDTH, label: items[1], color: palette.primary.main },
  ];

  return (
    <Drawing sections={sections} clip={{ from, to, label: clip }} duckDb={duckDb}>
      {long && (
        <>
          {[BOUNDARY, next].map((x) => (
            <line key={x} x1={x} x2={x} y1={32} y2={HEIGHT - 14} stroke={faint} strokeDasharray="3 3" />
          ))}
          <text x={(BOUNDARY + next) / 2} y={MUSIC_Y + 4} fontSize={10} textAnchor="middle" fill={faint}>
            {wait}
          </text>
        </>
      )}
    </Drawing>
  );
}
