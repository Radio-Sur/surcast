import Alert from "@mui/material/Alert";
import Checkbox from "@mui/material/Checkbox";
import FormControlLabel from "@mui/material/FormControlLabel";
import TextField from "@mui/material/TextField";
import { useTranslation } from "react-i18next";
import type { SaveWebhookConfig } from "@/types/webhooks";
import { isMistyped, type WebhookForm } from "./webhook-form";

/** The settings of the chosen kind, with where to find them. */
export function TargetFields({
  form,
  isNew,
  hasSecret,
  onChange,
}: {
  form: WebhookForm;
  /** Otherwise hidden values are stored already. */
  isNew: boolean;
  /** A key for signing is stored. */
  hasSecret: boolean;
  onChange: (patch: Partial<WebhookForm>) => void;
}) {
  const { t } = useTranslation("webhooks");

  const input = (
    field: keyof SaveWebhookConfig,
    label: string,
    {
      hint,
      invalid,
      placeholder,
      hidden = false,
    }: { hint?: string; invalid?: string; placeholder?: string; hidden?: boolean } = {},
  ) => {
    const wrong = isMistyped(form, field);
    const stored = hidden && !isNew;
    return (
      <TextField
        size="small"
        required={!stored}
        label={label}
        value={form[field]}
        onChange={(e) => onChange({ [field]: e.target.value })}
        error={wrong}
        helperText={wrong ? invalid : hint}
        placeholder={stored ? t("stored_placeholder") : placeholder}
        slotProps={{ htmlInput: { autoComplete: "off" }, inputLabel: stored ? { shrink: true } : undefined }}
      />
    );
  };

  switch (form.kind) {
    case "generic":
      return (
        <>
          <Alert severity="info">{t("howto_generic")}</Alert>
          {input("url", t("url"), { invalid: t("url_invalid"), placeholder: "https://example.com/hook" })}
          <TextField
            size="small"
            label={t("secret")}
            value={form.secret}
            disabled={form.removeSecret}
            onChange={(e) => onChange({ secret: e.target.value })}
            helperText={t("secret_hint")}
            placeholder={hasSecret ? t("stored_placeholder") : undefined}
            slotProps={{ htmlInput: { autoComplete: "off" }, inputLabel: hasSecret ? { shrink: true } : undefined }}
          />
          {hasSecret && (
            <FormControlLabel
              control={
                <Checkbox
                  checked={form.removeSecret}
                  onChange={(e) => onChange({ removeSecret: e.target.checked, secret: "" })}
                />
              }
              label={t("secret_remove")}
            />
          )}
        </>
      );
    case "discord":
      return (
        <>
          <Alert severity="info">{t("howto_discord")}</Alert>
          {input("url", t("url"), {
            invalid: t("url_invalid"),
            placeholder: "https://discord.com/api/webhooks/…",
            hidden: true,
          })}
        </>
      );
    case "slack":
      return (
        <>
          <Alert severity="info">{t("howto_slack")}</Alert>
          {input("url", t("url"), {
            invalid: t("url_invalid"),
            placeholder: "https://hooks.slack.com/services/…",
            hidden: true,
          })}
        </>
      );
    case "telegram":
      return (
        <>
          <Alert severity="info">{t("howto_telegram")}</Alert>
          {input("token", t("token"), { invalid: t("token_invalid"), placeholder: "123456789:AAE…", hidden: true })}
          {input("chat_id", t("chat_id"), {
            placeholder: "@channel",
            hint: t("chat_id_hint"),
            invalid: t("chat_id_invalid"),
          })}
        </>
      );
    case "tunein":
      return (
        <>
          <Alert severity="info">{t("howto_tunein")}</Alert>
          {input("partner_id", t("partner_id"))}
          {input("partner_key", t("partner_key"), { hidden: true })}
          {input("station_key_id", t("station_key_id"), {
            placeholder: "s12345",
            hint: t("station_key_id_hint"),
            invalid: t("station_key_id_invalid"),
          })}
        </>
      );
  }
}
