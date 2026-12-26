import Save from "@mui/icons-material/Save";
import Button from "@mui/material/Button";
import FormControlLabel from "@mui/material/FormControlLabel";
import FormHelperText from "@mui/material/FormHelperText";
import Switch from "@mui/material/Switch";
import TextField from "@mui/material/TextField";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import type { WebSettings } from "@/types/web";
import { Section } from "./section";
import { useSave } from "./use-save";

export function AddressSection({ settings }: { settings: WebSettings }) {
  const { t } = useTranslation(["https", "common"]);
  const { save, saving } = useSave(settings);
  const [address, setAddress] = useState(settings.public_url);
  const [proxyStreams, setProxyStreams] = useState(settings.proxy_streams);
  const helpId = useId();

  const known = address.trim() !== "";
  const dirty = address.trim() !== settings.public_url || proxyStreams !== settings.proxy_streams;

  return (
    <Section title={t("address_title")} help={t("address_help")}>
      <TextField
        fullWidth
        size="small"
        type="url"
        label={t("address_label")}
        placeholder="https://radio.example.com"
        value={address}
        onChange={(e) => setAddress(e.target.value)}
        helperText={t("address_field_help")}
        sx={{ maxWidth: 560 }}
      />
      <div>
        <FormControlLabel
          control={
            <Switch
              checked={known && proxyStreams}
              disabled={!known}
              onChange={(e) => setProxyStreams(e.target.checked)}
              slotProps={{ input: { "aria-describedby": helpId } }}
            />
          }
          label={t("proxy_streams")}
        />
        <FormHelperText id={helpId}>{t(known ? "proxy_streams_help" : "proxy_streams_needs_address")}</FormHelperText>
      </div>
      <Button
        variant="contained"
        startIcon={<Save />}
        disabled={!dirty || saving}
        onClick={() =>
          save({ public_url: address.trim(), proxy_streams: proxyStreams }, (saved) => setAddress(saved.public_url))
        }
      >
        {t(saving ? "common:saving" : "common:save")}
      </Button>
    </Section>
  );
}
