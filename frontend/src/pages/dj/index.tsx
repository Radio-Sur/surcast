import Logout from "@mui/icons-material/Logout";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import IconButton from "@mui/material/IconButton";
import Skeleton from "@mui/material/Skeleton";
import Tooltip from "@mui/material/Tooltip";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { LanguageMenu } from "@/components/language-menu";
import { ThemeToggle } from "@/components/theme-toggle";
import { serverMessage } from "@/lib/is-http-error";
import { SnackbarProvider } from "@/providers/snackbar-provider";
import { ConnectionCard } from "./connection-card";
import { useDjStatus } from "./hooks";
import { JinglesCard } from "./jingles-card";
import { DjProvider, useDj } from "./provider";
import { RecordingsCard } from "./recordings-card";
import { ShowCard } from "./show-card";
import { DjSignIn } from "./sign-in";

function DjHome({ token }: { token: string }) {
  const { t } = useTranslation();
  const { signOut } = useDj();
  const { data: status, isError, error } = useDjStatus();

  return (
    <Box sx={{ width: "100%", maxWidth: 760, mx: "auto", px: { xs: 1.5, sm: 3 }, pb: 4 }}>
      <Box component="header" sx={{ display: "flex", alignItems: "center", gap: 1, py: 2 }}>
        <Box sx={{ flex: 1, minWidth: 0, overflowWrap: "anywhere" }}>
          <Typography variant="h5" component="h1">
            {status?.name ?? t("dj:title")}
          </Typography>
          {status && (
            <Typography variant="body2" color="text.secondary">
              {status.station.name}
            </Typography>
          )}
        </Box>
        <LanguageMenu />
        <ThemeToggle />
        <Tooltip title={t("nav:log_out")}>
          <IconButton size="small" onClick={signOut}>
            <Logout fontSize="small" />
          </IconButton>
        </Tooltip>
      </Box>
      <Box component="main" sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        {isError && <Alert severity="error">{status ? t("dj:outdated") : serverMessage(error)}</Alert>}
        {status ? (
          <>
            <ShowCard status={status} />
            {status.jingles_enabled && <JinglesCard onAir={status.on_air?.streamer_id === status.id} />}
            <ConnectionCard connection={status.connection} />
          </>
        ) : (
          !isError && <Skeleton variant="rounded" height={240} />
        )}
        <RecordingsCard token={token} />
      </Box>
    </Box>
  );
}

function Content() {
  const { token } = useDj();
  return token ? <DjHome token={token} /> : <DjSignIn />;
}

/** For DJs, whose accounts open nothing else. Works without the panel around it. */
export function DjPage() {
  return (
    <SnackbarProvider>
      <DjProvider>
        <Content />
      </DjProvider>
    </SnackbarProvider>
  );
}
