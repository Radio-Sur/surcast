import Add from "@mui/icons-material/Add";
import Delete from "@mui/icons-material/Delete";
import Box from "@mui/material/Box";
import FormHelperText from "@mui/material/FormHelperText";
import IconButton from "@mui/material/IconButton";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import type { StreamerScheduleItem } from "@/types/live";

/** Index = `day_of_week`. */
const DAYS = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"] as const;
const TIMES = ["start_time", "end_time"] as const;

export function slotError(slot: StreamerScheduleItem): "slot_incomplete" | "slot_same" | null {
  if (!slot.start_time || !slot.end_time) return "slot_incomplete";
  return slot.start_time === slot.end_time ? "slot_same" : null;
}

/** Hours of every weekday. A slot belongs to the day it starts on. */
export function WeeklyScheduleEditor({
  schedule,
  onChange,
}: {
  schedule: StreamerScheduleItem[];
  onChange: (schedule: StreamerScheduleItem[]) => void;
}) {
  const { t } = useTranslation();

  const renderSlot = (slot: StreamerScheduleItem, index: number, dayName: string) => {
    const problem = slotError(slot);
    return (
      <Box key={index}>
        <Box sx={{ display: "flex", alignItems: "center", gap: 1 }}>
          {TIMES.map((field) => (
            <TextField
              key={field}
              type="time"
              size="small"
              fullWidth
              label={field === "start_time" ? t("live:slot_from") : t("live:slot_to")}
              value={slot[field]}
              onChange={(e) => onChange(schedule.map((s, i) => (i === index ? { ...s, [field]: e.target.value } : s)))}
              error={!!problem}
              slotProps={{ inputLabel: { shrink: true } }}
            />
          ))}
          <IconButton
            size="small"
            color="error"
            aria-label={t("live:slot_remove", { day: dayName, start: slot.start_time })}
            onClick={() => onChange(schedule.filter((_, i) => i !== index))}
          >
            <Delete fontSize="small" />
          </IconButton>
        </Box>
        {problem ? (
          <FormHelperText error>{t(`live:${problem}`)}</FormHelperText>
        ) : (
          slot.end_time < slot.start_time && <FormHelperText>{t("live:slot_overnight")}</FormHelperText>
        )}
      </Box>
    );
  };

  return (
    <Box sx={{ border: 1, borderColor: "divider", borderRadius: 2 }}>
      {DAYS.map((key, day) => {
        const name = t(`schedule:day_${key}`);
        return (
          <Box
            key={key}
            role="group"
            aria-label={name}
            sx={{
              display: "flex",
              alignItems: "flex-start",
              flexWrap: "wrap",
              gap: 1,
              px: 1.5,
              py: 1,
              borderTop: day === 0 ? 0 : 1,
              borderColor: "divider",
            }}
          >
            <Typography variant="body2" sx={{ width: 110, lineHeight: "34px", fontWeight: 500 }}>
              {name}
            </Typography>
            <Box
              sx={{
                order: { xs: 1, sm: 0 },
                flex: { xs: "1 1 100%", sm: 1 },
                minWidth: 0,
                display: "flex",
                flexDirection: "column",
                gap: 1.5,
              }}
            >
              {schedule.map((slot, index) => (slot.day_of_week === day ? renderSlot(slot, index, name) : null))}
            </Box>
            <IconButton
              size="small"
              aria-label={t("live:slot_add", { day: name })}
              onClick={() => onChange([...schedule, { day_of_week: day, start_time: "18:00", end_time: "20:00" }])}
              sx={{ ml: { xs: "auto", sm: 0 } }}
            >
              <Add fontSize="small" />
            </IconButton>
          </Box>
        );
      })}
    </Box>
  );
}
