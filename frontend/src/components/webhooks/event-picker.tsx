import Box from "@mui/material/Box";
import Checkbox from "@mui/material/Checkbox";
import FormControlLabel from "@mui/material/FormControlLabel";
import FormGroup from "@mui/material/FormGroup";
import Typography from "@mui/material/Typography";
import { useId } from "react";
import { useTranslation } from "react-i18next";
import { eventGroups } from "@/lib/webhook-events";
import type { WebhookEvent } from "@/types/webhooks";

export function EventPicker({
  forServer,
  selected,
  onChange,
}: {
  forServer: boolean;
  selected: WebhookEvent[];
  onChange: (selected: WebhookEvent[]) => void;
}) {
  const { t } = useTranslation("webhooks");
  const id = useId();

  const toggle = (event: WebhookEvent) =>
    onChange(selected.includes(event) ? selected.filter((other) => other !== event) : [...selected, event]);

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 1.5 }}>
      <Box>
        <Typography variant="subtitle1" component="h3" sx={{ fontWeight: 600 }}>
          {t("events_title")}
        </Typography>
        <Typography variant="body2" color={selected.length === 0 ? "error" : "text.secondary"}>
          {t(selected.length === 0 ? "events_none" : "events_help")}
        </Typography>
      </Box>
      {eventGroups(forServer).map((group) => (
        <Box key={group.name} role="group" aria-labelledby={`${id}-${group.name}`}>
          <Typography id={`${id}-${group.name}`} variant="subtitle2" color="text.secondary">
            {t(`event_groups.${group.name}`)}
          </Typography>
          <FormGroup sx={{ display: "grid", gridTemplateColumns: { xs: "1fr", sm: "1fr 1fr" }, columnGap: 2 }}>
            {group.events.map((event) => (
              <FormControlLabel
                key={event}
                sx={{ alignItems: "flex-start", mr: 0 }}
                control={
                  <Checkbox
                    checked={selected.includes(event)}
                    onChange={() => toggle(event)}
                    slotProps={{
                      input: { "aria-label": t(`events.${event}.label`), "aria-describedby": `${id}-${event}` },
                    }}
                  />
                }
                label={
                  <Box sx={{ py: 1 }}>
                    {t(`events.${event}.label`)}
                    <Typography id={`${id}-${event}`} variant="body2" color="text.secondary">
                      {t(`events.${event}.help`)}
                    </Typography>
                  </Box>
                }
              />
            ))}
          </FormGroup>
        </Box>
      ))}
    </Box>
  );
}
