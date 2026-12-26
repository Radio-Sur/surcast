import Delete from "@mui/icons-material/Delete";
import Upgrade from "@mui/icons-material/Upgrade";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import Chip from "@mui/material/Chip";
import IconButton from "@mui/material/IconButton";
import LinearProgress from "@mui/material/LinearProgress";
import Paper from "@mui/material/Paper";
import Skeleton from "@mui/material/Skeleton";
import Table from "@mui/material/Table";
import TableBody from "@mui/material/TableBody";
import TableCell from "@mui/material/TableCell";
import TableContainer from "@mui/material/TableContainer";
import TableHead from "@mui/material/TableHead";
import TableRow from "@mui/material/TableRow";
import TextField from "@mui/material/TextField";
import Tooltip from "@mui/material/Tooltip";
import Typography from "@mui/material/Typography";
import { type FormEvent, useState } from "react";
import { useTranslation } from "react-i18next";
import { useInstallPackage, usePythonStatus, useRemovePackage, useSetupPython } from "@/hooks/use-tts";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { PythonPackage, PythonState } from "@/types/tts";
import { ConfirmDialog } from "./confirm-dialog";
import { LoadError } from "./load-error";
import { MonoBlock } from "./mono-block";

const STATE_COLORS = {
  missing: "default",
  installing: "info",
  ready: "success",
  failed: "error",
} as const satisfies Record<PythonState, string>;

function PackageBadge({ item }: { item: PythonPackage }) {
  const { t } = useTranslation(["tts", "common"]);
  if (item.builtin) return <Chip size="small" variant="outlined" color="primary" label={t("package_builtin")} />;
  if (!item.requested) return <Chip size="small" variant="outlined" label={t("package_transitive")} />;
  return null;
}

function PackageTable({
  packages,
  disabled,
  onUpgrade,
  onRemove,
}: {
  packages: PythonPackage[];
  disabled: boolean;
  onUpgrade: (name: string) => void;
  onRemove: (name: string) => void;
}) {
  const { t } = useTranslation(["tts", "common"]);
  return (
    <TableContainer component={Paper} variant="outlined" sx={{ borderRadius: 3 }}>
      <Table size="small">
        <TableHead>
          <TableRow>
            <TableCell sx={{ fontWeight: 600 }}>{t("package_name")}</TableCell>
            <TableCell sx={{ fontWeight: 600 }}>{t("package_version")}</TableCell>
            <TableCell />
          </TableRow>
        </TableHead>
        <TableBody>
          {packages.map((item) => (
            <TableRow key={item.name} hover>
              <TableCell>
                <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
                  <Typography variant="body2" sx={{ fontFamily: "monospace", overflowWrap: "anywhere" }}>
                    {item.name}
                  </Typography>
                  <PackageBadge item={item} />
                </Box>
              </TableCell>
              <TableCell>
                {item.version ? (
                  <Typography variant="body2" sx={{ fontFamily: "monospace" }}>
                    {item.version}
                  </Typography>
                ) : (
                  <Chip size="small" variant="outlined" color="warning" label={t("package_not_installed")} />
                )}
              </TableCell>
              <TableCell align="right" sx={{ whiteSpace: "nowrap", height: 53 }}>
                {(item.requested || item.builtin) && (
                  <Tooltip title={t("package_upgrade")}>
                    <span>
                      <IconButton
                        size="small"
                        aria-label={t("package_upgrade_named", { name: item.name })}
                        disabled={disabled}
                        onClick={() => onUpgrade(item.name)}
                      >
                        <Upgrade fontSize="small" />
                      </IconButton>
                    </span>
                  </Tooltip>
                )}
                {item.requested && !item.builtin && (
                  <IconButton
                    size="small"
                    color="error"
                    aria-label={t("package_remove_named", { name: item.name })}
                    disabled={disabled}
                    onClick={() => onRemove(item.name)}
                  >
                    <Delete fontSize="small" />
                  </IconButton>
                )}
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </TableContainer>
  );
}

export function PythonTab() {
  const { t } = useTranslation(["tts", "common"]);
  const { showError } = useSnackbar();
  const { data: status, error, refetch } = usePythonStatus();
  const setup = useSetupPython();
  const install = useInstallPackage();
  const remove = useRemovePackage();
  const [requirement, setRequirement] = useState("");
  const [removing, setRemoving] = useState<string | null>(null);

  if (!status) {
    return error ? <LoadError error={error} onRetry={refetch} /> : <Skeleton variant="rounded" height={300} />;
  }

  const installing = status.state === "installing";
  const busy = installing || setup.isPending || install.isPending || remove.isPending;

  const handleSetup = () =>
    setup.mutate(undefined, {
      onError: (err) => reportHttpError(showError, err, "Failed to set up the Python environment"),
    });

  const handleInstall = (value: string, onSuccess?: () => void) =>
    install.mutate(value, {
      onSuccess,
      onError: (err) => reportHttpError(showError, err, "Failed to install the Python package"),
    });

  const handleSubmit = (event: FormEvent) => {
    event.preventDefault();
    const value = requirement.trim();
    if (value && !busy) handleInstall(value, () => setRequirement(""));
  };

  const handleRemove = (name: string) =>
    remove.mutate(name, {
      onSuccess: () => setRemoving(null),
      onError: (err) => reportHttpError(showError, err, "Failed to remove the Python package"),
    });

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3, maxWidth: 900 }}>
      <Typography variant="body2" color="text.secondary">
        {t("python_intro")}
      </Typography>

      <Card variant="outlined" sx={{ borderRadius: 3 }}>
        <CardContent sx={{ display: "flex", flexDirection: "column", gap: 2, p: 2, "&:last-child": { pb: 2 } }}>
          <Box role="status" sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
            <Chip variant="outlined" color={STATE_COLORS[status.state]} label={t(`python_state_${status.state}`)} />
            {status.python_version && (
              <Typography variant="body2" color="text.secondary">
                {t("python_version", { version: status.python_version })}
              </Typography>
            )}
          </Box>
          {installing && (
            <>
              <LinearProgress aria-label={t("python_state_installing")} />
              <Typography variant="body2">{t("python_installing_help")}</Typography>
            </>
          )}
          {status.state === "missing" && <Typography variant="body2">{t("python_missing_help")}</Typography>}
          {status.state === "failed" && (
            <Alert severity="error" sx={{ "& .MuiAlert-message": { flex: 1, minWidth: 0 } }}>
              <Typography variant="body2" sx={{ mb: 1 }}>
                {t("python_failed_help")}
              </Typography>
              {status.error && <MonoBlock>{status.error}</MonoBlock>}
            </Alert>
          )}
          {(status.state === "missing" || status.state === "failed") && (
            <Button variant="contained" onClick={handleSetup} disabled={busy} sx={{ alignSelf: "flex-start" }}>
              {t(status.state === "missing" ? "python_setup" : "retry")}
            </Button>
          )}
        </CardContent>
      </Card>

      {status.state !== "missing" && (
        <>
          <Box
            component="form"
            onSubmit={handleSubmit}
            sx={{ display: "flex", flexDirection: { xs: "column", sm: "row" }, alignItems: "flex-start", gap: 1.5 }}
          >
            <TextField
              fullWidth
              size="small"
              label={t("package_requirement")}
              helperText={t("package_requirement_help")}
              value={requirement}
              onChange={(e) => setRequirement(e.target.value)}
              slotProps={{ htmlInput: { autoCapitalize: "none", autoCorrect: "off", spellCheck: false } }}
            />
            <Button type="submit" variant="contained" disabled={busy || !requirement.trim()} sx={{ flexShrink: 0 }}>
              {t("package_install")}
            </Button>
          </Box>

          <Box sx={{ display: "flex", flexDirection: "column", gap: 1.5 }}>
            <Typography variant="subtitle1" component="h3" sx={{ fontWeight: 600 }}>
              {t("packages_title")}
            </Typography>
            {status.packages.length > 0 ? (
              <PackageTable
                packages={status.packages}
                disabled={busy}
                onUpgrade={handleInstall}
                onRemove={setRemoving}
              />
            ) : (
              <Paper
                variant="outlined"
                sx={{ py: 6, px: 2, textAlign: "center", color: "text.secondary", borderRadius: 3 }}
              >
                {t("packages_empty")}
              </Paper>
            )}
          </Box>
        </>
      )}

      {removing && (
        <ConfirmDialog
          title={t("package_remove_title")}
          message={t("package_remove_body", { name: removing })}
          confirmLabel={remove.isPending ? t("common:deleting") : t("common:delete")}
          pending={remove.isPending}
          onConfirm={() => handleRemove(removing)}
          onClose={() => setRemoving(null)}
        />
      )}
    </Box>
  );
}
