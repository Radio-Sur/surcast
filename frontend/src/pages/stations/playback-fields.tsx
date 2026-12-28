import Box from "@mui/material/Box";
import Checkbox from "@mui/material/Checkbox";
import FormControlLabel from "@mui/material/FormControlLabel";
import FormHelperText from "@mui/material/FormHelperText";
import MenuItem from "@mui/material/MenuItem";
import Slider from "@mui/material/Slider";
import Switch from "@mui/material/Switch";
import TextField from "@mui/material/TextField";
import ToggleButton from "@mui/material/ToggleButton";
import ToggleButtonGroup from "@mui/material/ToggleButtonGroup";
import Typography from "@mui/material/Typography";
import { type ReactNode, useId } from "react";
import { useTranslation } from "react-i18next";
import type { BlockKind, Placement } from "@/types/blocks";
import { BridgePreview, OverlayPreview } from "./overlay-preview";
import {
  isOffsetValid,
  MAX_OFFSET_SECONDS,
  MIN_DUCK_DB,
  type PlaybackAnchor,
  type PlaybackForm,
  songAnchor,
} from "./playback-form";

const MODES = ["insert", "overlay", "bridge"] as const;
const TARGETS = ["song", "block"] as const;
const PLACEMENTS: Placement[] = ["before", "after"];
const DUCK_MARKS = [
  [MIN_DUCK_DB, "silent"],
  [-24, "far"],
  [-12, "quiet"],
  [0, "full"],
] as const;

function duckLevel(db: number) {
  if (db === 0) return "full";
  if (db > -9) return "little";
  if (db > -19) return "quiet";
  return db > -31 ? "far" : "silent";
}

const toSeconds = (input: string) => (isOffsetValid(input) ? Number(input) : 0);

function SecondsField({ label, value, onChange }: { label: string; value: string; onChange: (value: string) => void }) {
  const { t } = useTranslation("tts-rules");
  const valid = isOffsetValid(value);
  return (
    <TextField
      type="number"
      fullWidth
      size="small"
      label={label}
      value={value}
      onChange={(e) => onChange(e.target.value)}
      error={!valid}
      helperText={valid ? undefined : t("number_range", { min: 0, max: MAX_OFFSET_SECONDS })}
      slotProps={{ htmlInput: { min: 0, max: MAX_OFFSET_SECONDS, step: 0.5, inputMode: "decimal" } }}
    />
  );
}

function Preview({ caption, children }: { caption: string; children: ReactNode }) {
  return (
    <Box
      component="figure"
      sx={{ m: 0, p: 1.5, border: 1, borderColor: "divider", borderRadius: 2, bgcolor: "action.hover" }}
    >
      {children}
      <Typography component="figcaption" variant="caption" color="text.secondary">
        {caption}
      </Typography>
    </Box>
  );
}

/** Whether speech or a jingle takes a turn of its own or lies over the program, and where. */
export function PlaybackFields({
  clip,
  anchor,
  form,
  onChange,
}: {
  clip: BlockKind;
  anchor: PlaybackAnchor;
  form: PlaybackForm;
  onChange: (patch: Partial<PlaybackForm>) => void;
}) {
  const { t, i18n } = useTranslation("tts-rules");
  const titleId = useId();
  const duckId = useId();
  const keepHintId = useId();
  const song = songAnchor(anchor);
  const overlay = form.mode === "overlay";
  const bridge = form.mode === "bridge";
  const overBlock = song !== null && song !== "item" && form.overlay_target === "block";
  const duckDb = form.duck ? form.duck_db : 0;

  const formatSeconds = (seconds: number) => new Intl.NumberFormat(i18n.language).format(seconds);
  const offsetSeconds = toSeconds(form.overlay_offset);
  const leadInSeconds = toSeconds(form.lead_in);
  const leadOutSeconds = toSeconds(form.lead_out);
  const leadSeconds = leadInSeconds + leadOutSeconds;

  const placementLabel = (placement: Placement) => {
    if (bridge && song) return t(`bridge_${song}_${placement}`);
    if (overlay && overBlock) return t(`over_block_${placement}`);
    if (song === "item") return t(`over_item_${placement}`);
    if (song) return t(`${overlay ? "over" : "placement"}_${song}_${placement}`);
  };
  const previewText = !song
    ? t(anchor === "now" ? "preview_now" : "preview_due")
    : t(`preview_${form.placement}`, { seconds: formatSeconds(offsetSeconds) });

  return (
    <Box role="group" aria-labelledby={titleId} sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
      <Box>
        <Typography id={titleId} variant="body2" color="text.secondary" sx={{ mb: 1 }}>
          {t("play_title")}
        </Typography>
        <ToggleButtonGroup
          exclusive
          fullWidth
          size="small"
          value={form.mode}
          onChange={(_, mode: PlaybackForm["mode"] | null) => mode && onChange({ mode })}
          aria-labelledby={titleId}
        >
          {MODES.map((mode) => (
            <ToggleButton key={mode} value={mode} sx={{ textTransform: "none" }}>
              {t(`play_${mode}`)}
            </ToggleButton>
          ))}
        </ToggleButtonGroup>
        <FormHelperText>{t(`play_${form.mode}_hint`)}</FormHelperText>
      </Box>

      {overlay && song && song !== "item" && (
        <TextField
          select
          size="small"
          label={t("play_over")}
          value={form.overlay_target}
          onChange={(e) => onChange({ overlay_target: e.target.value as PlaybackForm["overlay_target"] })}
          helperText={overBlock ? t("play_over_block_hint") : undefined}
        >
          {TARGETS.map((target) => (
            <MenuItem key={target} value={target}>
              {t(`play_over_${target}`)}
            </MenuItem>
          ))}
        </TextField>
      )}

      {song && (overlay || bridge || song !== "item") && (
        <Box sx={{ display: "flex", flexDirection: { xs: "column", sm: "row" }, gap: 2 }}>
          <TextField
            select
            fullWidth
            size="small"
            label={t("placement")}
            value={form.placement}
            onChange={(e) => onChange({ placement: e.target.value as Placement })}
          >
            {PLACEMENTS.map((placement) => (
              <MenuItem key={placement} value={placement}>
                {placementLabel(placement)}
              </MenuItem>
            ))}
          </TextField>
          {overlay && (
            <SecondsField
              label={t(`overlay_offset_${form.placement}`)}
              value={form.overlay_offset}
              onChange={(overlay_offset) => onChange({ overlay_offset })}
            />
          )}
        </Box>
      )}

      {bridge && (
        <Box sx={{ display: "flex", flexDirection: { xs: "column", sm: "row" }, gap: 2 }}>
          <SecondsField label={t("lead_in")} value={form.lead_in} onChange={(lead_in) => onChange({ lead_in })} />
          <SecondsField label={t("lead_out")} value={form.lead_out} onChange={(lead_out) => onChange({ lead_out })} />
        </Box>
      )}

      {(overlay || bridge) && (
        <Box>
          <FormControlLabel
            control={<Switch checked={form.duck} onChange={(_, duck) => onChange({ duck })} />}
            label={t("duck_switch")}
          />
          {form.duck && (
            <>
              <Typography id={duckId} variant="body2" color="text.secondary">
                {t("duck")}
              </Typography>
              <Box sx={{ px: { xs: 4, sm: 5 } }}>
                <Slider
                  min={MIN_DUCK_DB}
                  max={0}
                  value={form.duck_db}
                  onChange={(_, value) => onChange({ duck_db: value as number })}
                  valueLabelDisplay="auto"
                  valueLabelFormat={(db) => `${db} dB`}
                  getAriaValueText={(db) => `${db} dB`}
                  aria-labelledby={duckId}
                  marks={DUCK_MARKS.map(([value, level]) => ({ value, label: t(`duck_mark_${level}`) }))}
                  sx={{ "& .MuiSlider-markLabel": { typography: "caption" } }}
                />
              </Box>
            </>
          )}
          <FormHelperText>
            {form.duck && `${form.duck_db} dB. `}
            {t(`duck_${duckLevel(duckDb)}`)}
          </FormHelperText>
        </Box>
      )}

      {overlay && (
        <Preview caption={previewText}>
          <OverlayPreview
            at={!song ? "anywhere" : form.placement === "before" ? "beginning" : "end"}
            offsetSeconds={offsetSeconds}
            duckDb={duckDb}
            clip={t(`preview_clip_${clip}`)}
            under={{
              label: t(`preview_${!song ? "air" : song === "item" ? "item" : overBlock ? "block" : "song"}`),
              short: overBlock,
            }}
            neighbour={t("preview_song")}
          />
        </Preview>
      )}

      {bridge &&
        ([true, false] as const)
          // Nothing is shorter than no time at all.
          .filter((long) => long || leadSeconds > 0)
          .map((long) => (
            <Preview
              key={String(long)}
              caption={t(long ? "preview_bridge_long" : "preview_bridge_short", {
                in: formatSeconds(leadInSeconds),
                out: formatSeconds(leadOutSeconds),
                total: formatSeconds(leadSeconds),
              })}
            >
              <BridgePreview
                long={long}
                leadInSeconds={leadInSeconds}
                leadOutSeconds={leadOutSeconds}
                duckDb={duckDb}
                clip={t(`preview_clip_${clip}`)}
                items={[t("preview_song"), t("preview_next_song")]}
                wait={t("preview_wait")}
              />
            </Preview>
          ))}

      <Box>
        <FormControlLabel
          control={
            <Checkbox
              checked={form.keep_in_recordings}
              onChange={(_, keep_in_recordings) => onChange({ keep_in_recordings })}
              slotProps={{ input: { "aria-describedby": keepHintId } }}
            />
          }
          label={t("keep_in_recordings")}
        />
        <FormHelperText id={keepHintId}>{t("keep_in_recordings_hint")}</FormHelperText>
      </Box>
    </Box>
  );
}
