import FormControlLabel from "@mui/material/FormControlLabel";
import Switch from "@mui/material/Switch";
import { useTranslation } from "react-i18next";
import { OrderSelect } from "@/components/auto-dj/order-select";
import { SliderField } from "@/components/auto-dj/slider-field";
import type { SlotProgram } from "@/types";

/** The backend's value for a slot with an order but no window of its own. */
const DEFAULT_SONGS_AHEAD = 5;

/** How the songs of a slot are chosen. */
export function AutoDJFormFields({
  program,
  stationSongsAhead = DEFAULT_SONGS_AHEAD,
  readOnly,
  onChange,
}: {
  program: SlotProgram;
  /** AutoDJ's setting, which a slot without an order follows. */
  stationSongsAhead?: number;
  readOnly: boolean;
  onChange: (changed: Partial<SlotProgram>) => void;
}) {
  const { t } = useTranslation("auto-dj");
  const { source_type, auto_dj_mode: mode } = program;
  const inOwnOrder = source_type === "playlist" && !mode;
  return (
    <>
      {source_type !== "clock" && (
        <OrderSelect
          value={mode}
          canInherit={source_type === "playlist"}
          disabled={readOnly}
          onChange={(auto_dj_mode) => onChange({ auto_dj_mode })}
        />
      )}
      {!inOwnOrder && (
        <>
          <FormControlLabel
            control={
              <Switch
                size="small"
                checked={program.auto_dj_avoid_repeat ?? false}
                onChange={(e) => onChange({ auto_dj_avoid_repeat: e.target.checked })}
                disabled={readOnly}
              />
            }
            label={t("avoid_repeat")}
          />
          {program.auto_dj_avoid_repeat && (
            <SliderField
              label={(count) => t("min_gap", { count })}
              value={program.auto_dj_min_gap ?? 3}
              min={1}
              max={20}
              disabled={readOnly}
              onChange={(auto_dj_min_gap) => onChange({ auto_dj_min_gap })}
            />
          )}
          <SliderField
            label={(count) => t("songs_ahead", { count })}
            value={program.auto_dj_songs_ahead ?? (mode ? DEFAULT_SONGS_AHEAD : stationSongsAhead)}
            min={1}
            max={50}
            disabled={readOnly}
            onChange={(auto_dj_songs_ahead) => onChange({ auto_dj_songs_ahead })}
          />
        </>
      )}
    </>
  );
}
