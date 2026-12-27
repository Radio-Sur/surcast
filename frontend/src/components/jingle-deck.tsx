import GraphicEq from "@mui/icons-material/GraphicEq";
import PlayArrow from "@mui/icons-material/PlayArrow";
import Stop from "@mui/icons-material/Stop";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Typography from "@mui/material/Typography";
import { useEffect, useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { fmt } from "@/components/queue";
import type { DeckJingle, DeckSet } from "@/types/jingles";

interface JingleDeckProps {
  sets: DeckSet[];
  /** A rejection means that the jingle does not play. Reporting it is up to the caller. */
  onPlay: (jingleId: string) => Promise<unknown>;
  onStop: () => Promise<unknown>;
  /** While the station is not started. */
  disabled?: boolean;
}

/** Buttons that play a jingle at once, over whatever is on air. */
export function JingleDeck({ sets, onPlay, onStop, disabled = false }: JingleDeckProps) {
  const { t } = useTranslation("jingles");
  const baseId = useId();
  // The server does not tell when a jingle ends, so its length has to do.
  const [running, setRunning] = useState<DeckJingle | null>(null);

  useEffect(() => {
    if (!running) return;
    const timer = setTimeout(() => setRunning(null), running.duration_ms);
    return () => clearTimeout(timer);
  }, [running]);

  /** Unless another one was started in the meantime. */
  const clear = (ended: DeckJingle | null) => setRunning((current) => (current === ended ? null : current));

  const play = (jingle: DeckJingle) => {
    // A copy, so that pressing the same button again starts its time anew.
    const started = { ...jingle };
    setRunning(started);
    onPlay(jingle.id).catch(() => clear(started));
  };

  const stop = async () => {
    const stopped = running;
    try {
      await onStop();
      clear(stopped);
    } catch {
      // It goes on, and stays marked.
    }
  };

  if (sets.length === 0) {
    return (
      <Typography variant="body2" color="text.secondary">
        {t("deck_empty")}
      </Typography>
    );
  }

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
      <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1.5 }}>
        <Typography variant="body2" color="text.secondary" sx={{ flex: "1 1 240px" }}>
          {t("deck_hint")}
        </Typography>
        {/* Always there: somebody else may have started the jingle. */}
        <Button
          variant="outlined"
          color="error"
          startIcon={<Stop />}
          disabled={disabled}
          onClick={stop}
          sx={{ minHeight: 44 }}
        >
          {t("deck_stop")}
        </Button>
      </Box>
      {sets.map((set) => (
        <Box key={set.id} role="group" aria-labelledby={`${baseId}-${set.id}`}>
          <Typography
            id={`${baseId}-${set.id}`}
            variant="subtitle2"
            component="h3"
            sx={{ mb: 1, overflowWrap: "anywhere" }}
          >
            {set.name}
          </Typography>
          <Box sx={{ display: "grid", gridTemplateColumns: "repeat(auto-fill, minmax(140px, 1fr))", gap: 1 }}>
            {set.jingles.map((jingle) => {
              const isRunning = !disabled && running?.id === jingle.id;
              return (
                <Button
                  key={jingle.id}
                  variant={isRunning ? "contained" : "outlined"}
                  aria-pressed={isRunning}
                  disabled={disabled}
                  startIcon={isRunning ? <GraphicEq /> : <PlayArrow />}
                  onClick={() => play(jingle)}
                  sx={{
                    minHeight: 56,
                    justifyContent: "flex-start",
                    textAlign: "left",
                    textTransform: "none",
                    lineHeight: 1.3,
                    touchAction: "manipulation",
                  }}
                >
                  <Box component="span" sx={{ flex: 1, minWidth: 0, overflowWrap: "anywhere" }}>
                    {jingle.name}
                  </Box>{" "}
                  <Box component="span" sx={{ ml: 1, opacity: 0.8, fontVariantNumeric: "tabular-nums" }}>
                    {fmt(Math.max(1, Math.round(jingle.duration_ms / 1000)))}
                  </Box>
                </Button>
              );
            })}
          </Box>
        </Box>
      ))}
    </Box>
  );
}
