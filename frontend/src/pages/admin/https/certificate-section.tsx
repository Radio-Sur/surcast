import Alert from "@mui/material/Alert";
import FormControl from "@mui/material/FormControl";
import FormControlLabel from "@mui/material/FormControlLabel";
import FormLabel from "@mui/material/FormLabel";
import Radio from "@mui/material/Radio";
import RadioGroup from "@mui/material/RadioGroup";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import type { CertificateSource, WebSettings } from "@/types/web";
import { CertificateDetails } from "./certificate-details";
import { FilesForm, SelfSignedForm, UploadForm } from "./certificate-forms";
import { Section } from "./section";

const FORMS = { self_signed: SelfSignedForm, uploaded: UploadForm, files: FilesForm };
const SOURCES: CertificateSource[] = ["self_signed", "uploaded", "files"];

export function CertificateSection({ settings }: { settings: WebSettings }) {
  const { t } = useTranslation("https");
  const [source, setSource] = useState(settings.certificate_source);
  const labelId = useId();
  const Form = FORMS[source];
  const { certificate, error } = settings;
  // The other ones are shown with what they concern.
  const broken = error !== null && error !== "port_unavailable" && !(error === "expired" && certificate) && error;

  return (
    <Section title={t("certificate_title")} help={t("certificate_help")}>
      {broken && (
        <Alert severity="error">
          {t(`problem_${broken}`)} {certificate && t("still_using_last")}
        </Alert>
      )}
      {certificate ? (
        <CertificateDetails certificate={certificate} />
      ) : (
        <Typography variant="body2">{t("certificate_none")}</Typography>
      )}
      <FormControl>
        <FormLabel id={labelId}>{t("source_label")}</FormLabel>
        <RadioGroup
          aria-labelledby={labelId}
          value={source}
          onChange={(e) => setSource(e.target.value as CertificateSource)}
        >
          {SOURCES.map((value) => (
            <FormControlLabel key={value} value={value} control={<Radio />} label={t(`source_${value}`)} />
          ))}
        </RadioGroup>
      </FormControl>
      <Form settings={settings} />
    </Section>
  );
}
