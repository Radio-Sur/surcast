import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import CircularProgress from "@mui/material/CircularProgress";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Navigate, useNavigate } from "react-router-dom";
import { ErrorDetails } from "@/components/error-details";
import { isAppCode, TwoFactorCodeField } from "@/components/two-factor-code-field";
import { useAuth } from "@/hooks/use-auth";
import { ErrorCode } from "@/lib/error-codes";
import { type HttpErrorInfo, isHttpError } from "@/lib/is-http-error";

/** The second step, for accounts that use an authenticator app. */
function CodeStep({ challenge, onBack }: { challenge: string; onBack: (reason?: HttpErrorInfo) => void }) {
  const { t } = useTranslation(["two-factor", "auth"]);
  const { loginWithCode } = useAuth();
  const navigate = useNavigate();
  const [code, setCode] = useState("");
  const [error, setError] = useState<HttpErrorInfo | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const wrongCode = error?.code === ErrorCode.TWO_FACTOR_INVALID;

  const submit = async (entered: string) => {
    setError(null);
    setSubmitting(true);
    try {
      await loginWithCode(challenge, entered);
      navigate("/");
    } catch (err: unknown) {
      const info = isHttpError(err);
      if (info.code === ErrorCode.TWO_FACTOR_EXPIRED) {
        onBack(info);
        return;
      }
      if (info.code === ErrorCode.TWO_FACTOR_INVALID && isAppCode(entered)) setCode("");
      setError(info);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <Box
      component="form"
      onSubmit={(event: React.FormEvent) => {
        event.preventDefault();
        void submit(code);
      }}
      sx={{ display: "flex", flexDirection: "column", gap: 2.5 }}
    >
      {error && !wrongCode && <ErrorDetails title={error.message} details={error} onClose={() => setError(null)} />}
      <TwoFactorCodeField
        autoFocus
        withRecovery
        value={code}
        onChange={(value) => {
          setCode(value);
          setError(null);
        }}
        onComplete={submit}
        pending={submitting}
        error={wrongCode ? error.message : undefined}
      />
      <Button type="submit" variant="contained" size="large" fullWidth loading={submitting} disabled={!code}>
        {t("auth:sign_in")}
      </Button>
      <Button fullWidth disabled={submitting} onClick={() => onBack()}>
        {t("login_back")}
      </Button>
    </Box>
  );
}

export function LoginPage() {
  const { t } = useTranslation();
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [error, setError] = useState<HttpErrorInfo | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [challenge, setChallenge] = useState<string | null>(null);
  const navigate = useNavigate();
  const { login, setupComplete, isLoading } = useAuth();
  const formRef = useRef<HTMLFormElement>(null);
  const pwRef = useRef<HTMLInputElement>(null);

  if (isLoading || setupComplete === null) {
    return (
      <Box
        sx={{
          minHeight: "100vh",
          display: "flex",
          alignItems: "center",
          justifyContent: "center",
          bgcolor: "background.default",
        }}
      >
        <CircularProgress />
      </Box>
    );
  }

  if (!setupComplete) {
    return <Navigate to="/setup" replace />;
  }

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setError(null);
    setSubmitting(true);

    try {
      const nextStep = await login(username, password);
      if (nextStep) {
        setPassword("");
        setChallenge(nextStep);
      } else {
        navigate("/");
      }
    } catch (err: unknown) {
      const info = isHttpError(err);
      setError({ ...info, message: info.message || t("errors:login") });
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <Box
      sx={{
        minHeight: "100dvh",
        display: "flex",
        alignItems: "center",
        justifyContent: "center",
        bgcolor: "background.default",
        py: 3,
      }}
    >
      <Card sx={{ width: "100%", maxWidth: 420, mx: 2 }}>
        <CardContent sx={{ p: { xs: 3, sm: 4 } }}>
          <Box sx={{ display: "flex", alignItems: "center", gap: 1, justifyContent: "center", mt: -2, mb: 0.5 }}>
            <Box
              component="img"
              src="/sur_logo.png"
              alt={t("nav:brand_full")}
              sx={{ width: 52, height: 52, borderRadius: 1.5 }}
            />
            <Typography variant="h4" sx={{ fontWeight: 800, letterSpacing: "-0.03em", lineHeight: 1.2, mt: 0.5 }}>
              <Box component="span" sx={{ color: "primary.main" }}>
                {t("nav:brand_sur")}
              </Box>
              {t("nav:brand_cast")}
            </Typography>
          </Box>
          <Typography variant="body2" color="text.secondary" align="center" sx={{ mb: 3 }}>
            {challenge ? t("two-factor:login_title") : t("auth:title")}
          </Typography>

          {challenge ? (
            <CodeStep
              challenge={challenge}
              onBack={(reason) => {
                setChallenge(null);
                setError(reason ?? null);
              }}
            />
          ) : (
            <Box
              ref={formRef}
              component="form"
              onSubmit={handleSubmit}
              sx={{ display: "flex", flexDirection: "column", gap: 2.5 }}
            >
              {error && <ErrorDetails title={error.message} details={error} onClose={() => setError(null)} />}

              <TextField
                label={t("auth:username")}
                value={username}
                onChange={(e) => setUsername(e.target.value)}
                placeholder={t("auth:username_placeholder")}
                required
                fullWidth
                autoFocus={!username}
                autoComplete="username"
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    pwRef.current?.focus();
                  }
                }}
              />
              <TextField
                inputRef={pwRef}
                label={t("auth:password")}
                type="password"
                value={password}
                onChange={(e) => setPassword(e.target.value)}
                placeholder={t("auth:password_placeholder")}
                required
                fullWidth
                autoFocus={!!username}
                autoComplete="current-password"
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    formRef.current?.requestSubmit();
                  }
                }}
              />
              <Button
                type="submit"
                variant="contained"
                size="large"
                fullWidth
                disabled={submitting}
                sx={{ position: "relative" }}
              >
                {submitting ? <CircularProgress size={22} sx={{ color: "inherit" }} /> : t("auth:sign_in")}
              </Button>
            </Box>
          )}
        </CardContent>
      </Card>
    </Box>
  );
}
