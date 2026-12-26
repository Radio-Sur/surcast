import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Chip from "@mui/material/Chip";
import MenuItem from "@mui/material/MenuItem";
import Paper from "@mui/material/Paper";
import TextField from "@mui/material/TextField";
import Tooltip from "@mui/material/Tooltip";
import Typography from "@mui/material/Typography";
import { useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useWebhookPreview } from "@/hooks/use-webhooks";
import { serverMessage } from "@/lib/is-http-error";
import type { WebhookOwner } from "@/lib/services/webhooks";
import { tagsFor } from "@/lib/webhook-events";
import type { WebhookEvent } from "@/types/webhooks";

const MAX_LENGTH = 2000;

function Preview({ owner, event, message }: { owner: WebhookOwner; event: WebhookEvent; message: string }) {
  const { t } = useTranslation("webhooks");
  const { data, error } = useWebhookPreview(owner, event, message);
  if (error) return <Alert severity="error">{serverMessage(error)}</Alert>;
  if (!data) return null;
  if (data.error !== null) return <Alert severity="error">{t("preview_error", { error: data.error })}</Alert>;
  if (data.text === "") return <Alert severity="warning">{t("preview_empty")}</Alert>;
  return (
    <Paper variant="outlined" sx={{ p: 1.5, whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>
      {data.text}
    </Paper>
  );
}

/** Message template of a chat with its tags and a live preview. */
export function MessageEditor({
  owner,
  kind,
  events,
  message,
  onChange,
}: {
  owner: WebhookOwner;
  kind: "discord" | "slack" | "telegram";
  /** At least one. */
  events: WebhookEvent[];
  message: string;
  onChange: (message: string) => void;
}) {
  const { t } = useTranslation("webhooks");
  const field = useRef<HTMLTextAreaElement>(null);
  const [chosen, setChosen] = useState(events[0]);
  const event = events.includes(chosen) ? chosen : events[0];

  const insert = (tag: string) => {
    if (!field.current) return;
    // Unlike a new value, this leaves the cursor behind the tag.
    const { selectionStart, selectionEnd } = field.current;
    field.current.setRangeText(`{{${tag}}}`, selectionStart, selectionEnd, "end");
    onChange(field.current.value);
    field.current.focus();
  };

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 1.5 }}>
      <Box>
        <Typography variant="subtitle1" component="h3" sx={{ fontWeight: 600 }}>
          {t("message_title")}
        </Typography>
        <Typography variant="body2" color="text.secondary">
          {t("message_help")} {t(`message_format_${kind}`)}
        </Typography>
      </Box>
      <TextField
        multiline
        minRows={2}
        maxRows={8}
        label={t("message")}
        placeholder={t("message_placeholder")}
        value={message}
        onChange={(e) => onChange(e.target.value)}
        inputRef={field}
        slotProps={{ htmlInput: { maxLength: MAX_LENGTH }, inputLabel: { shrink: true } }}
      />
      <Box>
        <Typography variant="body2" color="text.secondary" sx={{ mb: 1 }}>
          {t("tags_help")}
        </Typography>
        <Box sx={{ display: "flex", flexWrap: "wrap", gap: 0.75 }}>
          {tagsFor(events).map(({ name, description }) => (
            <Tooltip key={name} title={t(description)} describeChild>
              <Chip
                size="small"
                variant="outlined"
                label={`{{${name}}}`}
                onClick={() => insert(name)}
                sx={{ fontFamily: "monospace" }}
              />
            </Tooltip>
          ))}
        </Box>
      </Box>
      <Box sx={{ display: "flex", flexDirection: "column", gap: 1 }}>
        <Box sx={{ display: "flex", alignItems: "center", justifyContent: "space-between", flexWrap: "wrap", gap: 1 }}>
          <Typography variant="subtitle2" component="h4">
            {t("preview")}
          </Typography>
          {events.length > 1 && (
            <TextField
              select
              size="small"
              label={t("preview_event")}
              value={event}
              onChange={(e) => setChosen(e.target.value as WebhookEvent)}
              sx={{ minWidth: 220 }}
            >
              {events.map((option) => (
                <MenuItem key={option} value={option}>
                  {t(`events.${option}.label`)}
                </MenuItem>
              ))}
            </TextField>
          )}
        </Box>
        <Box aria-live="polite">
          <Preview owner={owner} event={event} message={message} />
        </Box>
      </Box>
    </Box>
  );
}
