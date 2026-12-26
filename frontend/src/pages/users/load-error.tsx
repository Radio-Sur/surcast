import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import { useTranslation } from "react-i18next";
import { ErrorDetails } from "@/components/error-details";
import { isHttpError } from "@/lib/is-http-error";

export function LoadError({ error, onRetry }: { error: unknown; onRetry: () => void }) {
  const { t } = useTranslation("errors");
  const info = isHttpError(error);
  return (
    <Box sx={{ display: "flex", flexDirection: "column", alignItems: "flex-start", gap: 2 }}>
      <ErrorDetails title={info.message} details={info} />
      <Button variant="outlined" onClick={onRetry}>
        {t("retry")}
      </Button>
    </Box>
  );
}
