import FolderOpen from "@mui/icons-material/FolderOpen";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useCreateCertificate, useUploadCertificate } from "@/hooks/use-web-settings";
import { isHttpError } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { WebProblem, WebSettings } from "@/types/web";
import { useSave } from "./use-save";

interface FormProps {
  settings: WebSettings;
}

const COLUMN = { display: "flex", flexDirection: "column", alignItems: "flex-start", gap: 2, width: "100%" };

function suggestedNames({ certificate, public_url }: WebSettings) {
  if (certificate?.self_signed) return certificate.names;
  const hosts = [public_url && new URL(public_url).hostname, window.location.hostname, "localhost"];
  return [...new Set(hosts.filter((host) => host !== ""))];
}

export function SelfSignedForm({ settings }: FormProps) {
  const { t } = useTranslation("https");
  const { showError, showSnackbar } = useSnackbar();
  const create = useCreateCertificate();
  const [text, setText] = useState(() => suggestedNames(settings).join("\n"));
  const names = text.split(/[\s,;]+/).filter(Boolean);

  return (
    <Box sx={COLUMN}>
      <Typography variant="body2" color="text.secondary">
        {t("self_signed_help")}
      </Typography>
      <TextField
        fullWidth
        multiline
        minRows={2}
        size="small"
        label={t("names_label")}
        helperText={t("names_help")}
        value={text}
        onChange={(e) => setText(e.target.value)}
        sx={{ maxWidth: 560 }}
      />
      <Button
        variant="contained"
        disabled={names.length === 0 || create.isPending}
        onClick={() =>
          create.mutate(names, {
            onSuccess: (saved) => {
              setText(suggestedNames(saved).join("\n"));
              showSnackbar(t("certificate_created"), "success");
            },
            onError: (error) => reportHttpError(showError, error, "Failed to create a certificate"),
          })
        }
      >
        {t("create_certificate")}
      </Button>
    </Box>
  );
}

function PemField({
  label,
  help,
  value,
  onChange,
}: {
  label: string;
  help: string;
  value: string;
  onChange: (value: string) => void;
}) {
  const { t } = useTranslation("https");
  const input = useRef<HTMLInputElement>(null);
  return (
    <Box sx={{ ...COLUMN, gap: 1 }}>
      <TextField
        fullWidth
        multiline
        minRows={4}
        maxRows={8}
        size="small"
        label={label}
        helperText={help}
        value={value}
        onChange={(e) => onChange(e.target.value)}
        slotProps={{
          htmlInput: { spellCheck: false, autoComplete: "off", sx: { fontFamily: "monospace", fontSize: 13 } },
        }}
      />
      <Button size="small" startIcon={<FolderOpen />} onClick={() => input.current?.click()}>
        {t("choose_file")}
      </Button>
      <input
        ref={input}
        type="file"
        aria-label={t("file_for", { field: label })}
        accept=".pem,.crt,.cer,.key"
        hidden
        onChange={async (e) => {
          const field = e.target;
          const file = field.files?.[0];
          if (file) onChange(await file.text());
          // Lets the same file be chosen again.
          field.value = "";
        }}
      />
    </Box>
  );
}

export function UploadForm({ settings }: FormProps) {
  const { t } = useTranslation("https");
  const { showError, showSnackbar } = useSnackbar();
  const upload = useUploadCertificate();
  const [certificate, setCertificate] = useState("");
  const [key, setKey] = useState("");
  const [problem, setProblem] = useState<WebProblem | null>(null);

  const submit = () => {
    setProblem(null);
    upload.mutate(
      { certificate_pem: certificate, private_key_pem: key },
      {
        onSuccess: () => {
          setCertificate("");
          setKey("");
          showSnackbar(t("certificate_uploaded"), "success");
        },
        onError: (error) => {
          const info = isHttpError(error);
          if (info.code === "CERTIFICATE_INVALID" && info.details) setProblem(info.details as WebProblem);
          else reportHttpError(showError, error, "Failed to upload a certificate");
        },
      },
    );
  };

  return (
    <Box sx={COLUMN}>
      <PemField
        label={t("certificate_pem")}
        help={t("certificate_pem_help")}
        value={certificate}
        onChange={setCertificate}
      />
      <PemField label={t("key_pem")} help={t("key_pem_help")} value={key} onChange={setKey} />
      {problem && <Alert severity="error">{t(`problem_${problem}`)}</Alert>}
      <Button variant="contained" disabled={!certificate.trim() || !key.trim() || upload.isPending} onClick={submit}>
        {t(settings.certificate_source === "uploaded" ? "replace_certificate" : "use_certificate")}
      </Button>
    </Box>
  );
}

export function FilesForm({ settings }: FormProps) {
  const { t } = useTranslation("https");
  const { save, saving } = useSave(settings);
  const [certificate, setCertificate] = useState(settings.certificate_path);
  const [key, setKey] = useState(settings.private_key_path);
  const unchanged =
    settings.certificate_source === "files" &&
    certificate.trim() === settings.certificate_path &&
    key.trim() === settings.private_key_path;

  return (
    <Box sx={COLUMN}>
      <Typography variant="body2" color="text.secondary">
        {t("files_help")}
      </Typography>
      <TextField
        fullWidth
        size="small"
        label={t("certificate_path")}
        placeholder="/etc/letsencrypt/live/radio.example.com/fullchain.pem"
        value={certificate}
        onChange={(e) => setCertificate(e.target.value)}
      />
      <TextField
        fullWidth
        size="small"
        label={t("key_path")}
        placeholder="/etc/letsencrypt/live/radio.example.com/privkey.pem"
        value={key}
        onChange={(e) => setKey(e.target.value)}
      />
      <Button
        variant="contained"
        disabled={!certificate.trim() || !key.trim() || unchanged || saving}
        onClick={() =>
          save({ certificate_source: "files", certificate_path: certificate.trim(), private_key_path: key.trim() })
        }
      >
        {t("use_files")}
      </Button>
    </Box>
  );
}
