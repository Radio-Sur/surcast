import ToggleButton from "@mui/material/ToggleButton";
import ToggleButtonGroup from "@mui/material/ToggleButtonGroup";
import { useTranslation } from "react-i18next";
import type { ListenerRange } from "@/types";

const RANGES: ListenerRange[] = ["24h", "7d", "30d"];

export function RangeToggle({ value, onChange }: { value: ListenerRange; onChange: (range: ListenerRange) => void }) {
  const { t } = useTranslation();
  return (
    <ToggleButtonGroup
      size="small"
      exclusive
      value={value}
      aria-label={t("stats:range")}
      onChange={(_, range: ListenerRange | null) => {
        if (range) onChange(range);
      }}
    >
      {RANGES.map((range) => (
        <ToggleButton key={range} value={range}>
          {t(`stations:listeners_range_${range}`)}
        </ToggleButton>
      ))}
    </ToggleButtonGroup>
  );
}
