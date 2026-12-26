import Box from "@mui/material/Box";
import { useTheme } from "@mui/material/styles";
import { useId } from "react";

const WIDTH = 320;
const HEIGHT = 96;
/** Middle and half height of the program, below the clip. */
const MUSIC_Y = 60;
const MUSIC_HALF = 22;
const CLIP_WIDTH = 90;
/** Length of the fades around the clip. */
const FADE = 12;
const BAR = 5;

interface Section {
  from: number;
  to: number;
  label: string;
  color: string;
}

/**
 * A drawing, not to scale, of a clip above the program that is turned down
 * underneath. `at` is where the clip lies: over the beginning or the end of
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
  const clipPath = useId();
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
  const start = { beginning: 70 + shift, end: 250 - shift - CLIP_WIDTH, anywhere: 110 }[at];
  const end = start + CLIP_WIDTH;

  // How loud it sounds: ten decibels less are half as loud.
  const ducked = 2 ** (duckDb / 10);
  const volume = (x: number) => {
    const distance = Math.max(start - x, x - end, 0);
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
      {at === "anywhere" && (
        <line x1={start} x2={start} y1={0} y2={HEIGHT - 14} stroke={palette.text.primary} strokeDasharray="3 3" />
      )}
      <clipPath id={clipPath}>
        <rect x={start} y={4} width={CLIP_WIDTH - 6} height={26} />
      </clipPath>
      <rect x={start} y={4} width={CLIP_WIDTH} height={26} rx={6} fill={palette.info.main} />
      <text x={start + 8} y={21} fontSize={11} fill={palette.info.contrastText} clipPath={`url(#${clipPath})`}>
        {clip}
      </text>
    </Box>
  );
}
