import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import Chip from "@mui/material/Chip";
import Skeleton from "@mui/material/Skeleton";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useTwoFactor } from "@/hooks/use-two-factor";
import { LoadError } from "@/pages/users/load-error";
import type { TwoFactorStatus } from "@/types/two-factor";
import { DisableDialog, RenewDialog, SetupDialog } from "./two-factor-dialogs";

const FEW_CODES = 3;

type DialogName = "setup" | "renew" | "disable";

function Enabled({ status, onOpen }: { status: TwoFactorStatus; onOpen: (dialog: DialogName) => void }) {
  const { t } = useTranslation("two-factor");
  const left = status.recovery_codes_left;
  return (
    <>
      {left > FEW_CODES ? (
        <Typography variant="body2">{t("codes_left", { count: left })}</Typography>
      ) : (
        <Alert severity="warning" sx={{ width: "100%" }}>
          {left === 0 ? t("codes_none") : t("codes_few", { count: left })}
        </Alert>
      )}
      <Box sx={{ display: "flex", flexWrap: "wrap", gap: 1.5 }}>
        <Button variant={left > FEW_CODES ? "outlined" : "contained"} onClick={() => onOpen("renew")}>
          {t("renew")}
        </Button>
        <Button variant="outlined" color="error" onClick={() => onOpen("disable")}>
          {t("disable")}
        </Button>
      </Box>
    </>
  );
}

export function TwoFactorSection() {
  const { t } = useTranslation("two-factor");
  const { data: status, error, refetch } = useTwoFactor();
  const [dialog, setDialog] = useState<DialogName | null>(null);
  const close = () => setDialog(null);

  return (
    <Card variant="outlined" sx={{ borderRadius: 3 }}>
      <CardContent
        sx={{ display: "flex", flexDirection: "column", alignItems: "flex-start", gap: 2.5, p: { xs: 2, sm: 3 } }}
      >
        <div>
          <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", columnGap: 1 }}>
            <Typography variant="h6" component="h2">
              {t("title")}
            </Typography>
            {status?.enabled && <Chip size="small" color="success" label={t("on")} />}
          </Box>
          <Typography variant="body2" color="text.secondary">
            {t("help")}
          </Typography>
        </div>
        {status ? (
          status.enabled ? (
            <Enabled status={status} onOpen={setDialog} />
          ) : (
            <Button variant="contained" onClick={() => setDialog("setup")}>
              {t("enable")}
            </Button>
          )
        ) : error ? (
          <LoadError error={error} onRetry={refetch} />
        ) : (
          <Skeleton variant="rounded" width={140} height={36} />
        )}
        {dialog === "setup" && <SetupDialog onClose={close} />}
        {dialog === "renew" && <RenewDialog onClose={close} />}
        {dialog === "disable" && <DisableDialog onClose={close} />}
      </CardContent>
    </Card>
  );
}
