import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { formatDateTime } from "@/lib/format-date-time";
import type { WebCertificate } from "@/types/web";

const DAY = 24 * 60 * 60 * 1000;
/** Certificates that renew themselves are replaced about a month before. */
const WARN_DAYS = 21;

function Expiry({ certificate }: { certificate: WebCertificate }) {
  const { t } = useTranslation("https");
  const days = Math.floor((Date.parse(certificate.not_after) - Date.now()) / DAY);
  if (days < 0) return <Alert severity="error">{t("problem_expired")}</Alert>;
  if (days >= WARN_DAYS) return null;
  return <Alert severity="warning">{t(days === 0 ? "expires_today" : "expires_soon", { count: days })}</Alert>;
}

export function CertificateDetails({ certificate }: { certificate: WebCertificate }) {
  const { t, i18n } = useTranslation("https");
  const rows = [
    [t("certificate_names"), certificate.names.join(", ")],
    [t("certificate_issuer"), certificate.self_signed ? t("certificate_self_signed") : certificate.issuer],
    [t("certificate_from"), formatDateTime(certificate.not_before, i18n.language)],
    [t("certificate_until"), formatDateTime(certificate.not_after, i18n.language)],
    [t("certificate_fingerprint"), certificate.fingerprint_sha256.toUpperCase().replace(/..(?!$)/g, "$&:")],
  ];
  return (
    <>
      <Box
        component="dl"
        sx={{
          display: "grid",
          gridTemplateColumns: { xs: "minmax(0, 1fr)", sm: "max-content minmax(0, 1fr)" },
          columnGap: 3,
          rowGap: { xs: 0.25, sm: 1 },
          m: 0,
          width: "100%",
          "& dd": { m: 0, mb: { xs: 1, sm: 0 }, overflowWrap: "anywhere" },
        }}
      >
        {rows.map(([term, value]) => (
          <Box key={term} sx={{ display: "contents" }}>
            <Typography component="dt" variant="body2" color="text.secondary">
              {term}
            </Typography>
            <Typography component="dd" variant="body2">
              {value}
            </Typography>
          </Box>
        ))}
      </Box>
      <Expiry certificate={certificate} />
      {certificate.self_signed && <Alert severity="info">{t("self_signed_warning")}</Alert>}
    </>
  );
}
