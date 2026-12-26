import LockOutlined from "@mui/icons-material/LockOutlined";
import Button from "@mui/material/Button";
import Paper from "@mui/material/Paper";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { Link } from "react-router-dom";

export function NoAccess() {
  const { t } = useTranslation("auth");
  return (
    <Paper variant="outlined" sx={{ py: 8, px: 3, textAlign: "center", borderRadius: 3 }}>
      <LockOutlined sx={{ fontSize: 48, mb: 1, color: "text.disabled" }} />
      <Typography variant="h5" component="h1" gutterBottom>
        {t("no_access_title")}
      </Typography>
      <Typography color="text.secondary" sx={{ maxWidth: 480, mx: "auto", mb: 3 }}>
        {t("no_access_text")}
      </Typography>
      <Button component={Link} to="/" variant="contained">
        {t("no_access_back")}
      </Button>
    </Paper>
  );
}
