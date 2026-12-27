import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { type FormEvent, useState } from "react";
import { useTranslation } from "react-i18next";
import { useSearchParams } from "react-router-dom";
import { ErrorDetails } from "@/components/error-details";
import { LanguageMenu } from "@/components/language-menu";
import { ThemeToggle } from "@/components/theme-toggle";
import { type HttpErrorInfo, isHttpError } from "@/lib/is-http-error";
import { useDj } from "./provider";

export function DjSignIn() {
  const { t } = useTranslation();
  const { signIn, sessionEnded } = useDj();
  const [searchParams] = useSearchParams();
  // From the link the station gives its DJs.
  const [station, setStation] = useState(searchParams.get("station") ?? "");
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [error, setError] = useState<HttpErrorInfo | null>(null);
  const [submitting, setSubmitting] = useState(false);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setError(null);
    setSubmitting(true);
    try {
      await signIn({ station, username, password });
    } catch (err) {
      setError(isHttpError(err));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <Box
      component="main"
      sx={{
        minHeight: "100dvh",
        display: "flex",
        flexDirection: "column",
        alignItems: "center",
        justifyContent: "center",
        gap: 2,
        py: 3,
      }}
    >
      <Card sx={{ width: "calc(100% - 32px)", maxWidth: 420 }}>
        <CardContent sx={{ p: { xs: 3, sm: 4 } }}>
          <Box sx={{ display: "flex", alignItems: "center", gap: 1, justifyContent: "center", mb: 0.5 }}>
            <Box
              component="img"
              src="/sur_logo.png"
              alt={t("nav:brand_full")}
              sx={{ width: 52, height: 52, borderRadius: 1.5 }}
            />
            <Typography variant="h4" component="h1">
              {t("dj:title")}
            </Typography>
          </Box>
          <Typography variant="body2" color="text.secondary" align="center" sx={{ mb: 3 }}>
            {t("dj:sign_in_hint")}
          </Typography>
          <Box component="form" onSubmit={submit} sx={{ display: "flex", flexDirection: "column", gap: 2.5 }}>
            {error ? (
              <ErrorDetails title={error.message} details={error} onClose={() => setError(null)} />
            ) : (
              sessionEnded && <Alert severity="info">{t("dj:session_ended")}</Alert>
            )}
            <TextField
              label={t("dj:station")}
              value={station}
              onChange={(e) => setStation(e.target.value)}
              helperText={t("dj:station_hint")}
              required
              fullWidth
              autoFocus={!station}
              autoComplete="off"
              slotProps={{ htmlInput: { autoCapitalize: "none", spellCheck: false } }}
            />
            <TextField
              label={t("auth:username")}
              value={username}
              onChange={(e) => setUsername(e.target.value)}
              required
              fullWidth
              autoFocus={!!station}
              autoComplete="username"
              slotProps={{ htmlInput: { autoCapitalize: "none", spellCheck: false } }}
            />
            <TextField
              label={t("auth:password")}
              type="password"
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              required
              fullWidth
              autoComplete="current-password"
            />
            <Button type="submit" variant="contained" size="large" fullWidth loading={submitting}>
              {t("auth:sign_in")}
            </Button>
          </Box>
        </CardContent>
      </Card>
      <Box sx={{ display: "flex", gap: 1 }}>
        <LanguageMenu />
        <ThemeToggle />
      </Box>
    </Box>
  );
}
