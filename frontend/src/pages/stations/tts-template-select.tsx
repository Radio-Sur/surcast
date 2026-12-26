import Alert from "@mui/material/Alert";
import Link from "@mui/material/Link";
import MenuItem from "@mui/material/MenuItem";
import Skeleton from "@mui/material/Skeleton";
import TextField from "@mui/material/TextField";
import { useTranslation } from "react-i18next";
import { Link as RouterLink } from "react-router-dom";
import { useTtsTemplateOptions } from "@/hooks/use-tts";
import { serverMessage } from "@/lib/is-http-error";

export function TtsTemplateSelect({
  stationId,
  value,
  onChange,
}: {
  stationId: string;
  value: string;
  onChange: (templateId: string) => void;
}) {
  const { t } = useTranslation();
  const { data: templates, isError, error } = useTtsTemplateOptions(stationId);

  if (isError) return <Alert severity="error">{serverMessage(error)}</Alert>;
  if (!templates) return <Skeleton variant="rounded" height={40} />;
  if (templates.length === 0) {
    return (
      <Alert severity="info">
        {t("tts-rules:templates_empty")}{" "}
        <Link component={RouterLink} to="/admin/tts">
          {t("tts-rules:templates_create")}
        </Link>
      </Alert>
    );
  }
  return (
    <TextField
      select
      required
      fullWidth
      size="small"
      label={t("tts-rules:template")}
      value={value}
      onChange={(e) => onChange(e.target.value)}
    >
      {templates.map((template) => (
        <MenuItem key={template.id} value={template.id}>
          {template.name}
        </MenuItem>
      ))}
    </TextField>
  );
}
