import Alert from "@mui/material/Alert";
import FormControlLabel from "@mui/material/FormControlLabel";
import FormHelperText from "@mui/material/FormHelperText";
import Link from "@mui/material/Link";
import Switch from "@mui/material/Switch";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { Trans, useTranslation } from "react-i18next";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import type { WebSettings } from "@/types/web";
import { isServingHttps, ownHttpsAddress, redirectAddress } from "./https-address";
import { Section } from "./section";
import { useSave } from "./use-save";

const PAGE = "/admin/https";

export function HttpsSection({ settings }: { settings: WebSettings }) {
  const { t } = useTranslation("https");
  const { save, saving } = useSave(settings);
  const [turningOff, setTurningOff] = useState(false);
  const redirectHelpId = useId();

  const { origin, hostname, protocol } = window.location;
  const address = ownHttpsAddress(settings, hostname);
  const target = redirectAddress(settings, hostname);
  // Whoever is there already will still get there when redirected.
  const canRedirect = target === origin;

  const toggle = (enabled: boolean) => {
    if (!enabled && protocol === "https:") setTurningOff(true);
    else save({ https_enabled: enabled });
  };

  const redirectHelp = () => {
    if (settings.redirect_to_https && target) return t("redirect_active", { address: target });
    if (!target) return t("redirect_needs_https");
    if (canRedirect) return t("redirect_help", { address: target });
    return (
      <Trans
        t={t}
        i18nKey="redirect_open_first"
        values={{ address: target }}
        components={{ address: <Link href={`${target}${PAGE}`} /> }}
      />
    );
  };

  return (
    <Section title={t("https_title")} help={t("https_help")}>
      <FormControlLabel
        control={
          <Switch checked={settings.https_enabled} disabled={saving} onChange={(e) => toggle(e.target.checked)} />
        }
        label={t("https_enabled", { port: settings.https_port })}
      />
      {isServingHttps(settings) && (
        <Typography variant="body2">
          <Trans
            t={t}
            i18nKey="https_address"
            values={{ address }}
            components={{ address: <Link href={`${address}${PAGE}`} /> }}
          />
        </Typography>
      )}
      {settings.https_enabled && settings.error === "port_unavailable" && (
        <Alert severity="error">{t("https_port_unavailable", { port: settings.https_port })}</Alert>
      )}
      {settings.https_enabled && !settings.certificate && <Alert severity="error">{t("https_no_certificate")}</Alert>}
      <div>
        <FormControlLabel
          control={
            <Switch
              checked={settings.redirect_to_https}
              disabled={saving || (!settings.redirect_to_https && !canRedirect)}
              onChange={(e) => save({ redirect_to_https: e.target.checked })}
              slotProps={{ input: { "aria-describedby": redirectHelpId } }}
            />
          }
          label={t("redirect")}
        />
        <FormHelperText id={redirectHelpId}>{redirectHelp()}</FormHelperText>
      </div>
      {turningOff && (
        <ConfirmDialog
          title={t("turn_off_title")}
          message={t("turn_off_message")}
          confirmLabel={t("turn_off_confirm")}
          pending={saving}
          onConfirm={() => {
            setTurningOff(false);
            save({ https_enabled: false });
          }}
          onClose={() => setTurningOff(false)}
        />
      )}
    </Section>
  );
}
