import Add from "@mui/icons-material/Add";
import Delete from "@mui/icons-material/Delete";
import Edit from "@mui/icons-material/Edit";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import Chip from "@mui/material/Chip";
import IconButton from "@mui/material/IconButton";
import Paper from "@mui/material/Paper";
import Skeleton from "@mui/material/Skeleton";
import Table from "@mui/material/Table";
import TableBody from "@mui/material/TableBody";
import TableCell from "@mui/material/TableCell";
import TableContainer from "@mui/material/TableContainer";
import TableHead from "@mui/material/TableHead";
import TableRow from "@mui/material/TableRow";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { MobileList } from "@/components/mobile-list";
import { useIsMobile } from "@/hooks/use-is-mobile";
import { useDeleteTtsTemplate, useTtsTemplates } from "@/hooks/use-tts";
import { ErrorCode } from "@/lib/error-codes";
import { isHttpError } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { TtsTemplate } from "@/types/tts";
import { ConfirmDialog } from "./confirm-dialog";
import { LoadError } from "./load-error";
import { TemplateEditorDialog } from "./template-editor-dialog";

function KindChip({ kind }: { kind: TtsTemplate["kind"] }) {
  return <Chip size="small" variant="outlined" label={kind === "python" ? "Python" : "Handlebars"} />;
}

export function TemplatesTab({ onOpenPython }: { onOpenPython: () => void }) {
  const { t } = useTranslation(["tts", "common"]);
  const { showSnackbar, showError } = useSnackbar();
  const isMobile = useIsMobile();
  const { data: templates, error, refetch } = useTtsTemplates();
  const deleteTemplate = useDeleteTtsTemplate();
  const [editing, setEditing] = useState<TtsTemplate | "new" | null>(null);
  const [deleting, setDeleting] = useState<TtsTemplate | null>(null);

  if (!templates) {
    return error ? <LoadError error={error} onRetry={refetch} /> : <Skeleton variant="rounded" height={300} />;
  }

  const closeDelete = () => {
    setDeleting(null);
    deleteTemplate.reset();
  };

  const handleDelete = (template: TtsTemplate) =>
    deleteTemplate.mutate(template.id, {
      onSuccess: () => {
        showSnackbar(t("template_deleted"), "success");
        setDeleting(null);
      },
      onError: (err) => {
        // The dialog explains this one at length.
        if (isHttpError(err).code === ErrorCode.TTS_TEMPLATE_IN_USE) return;
        reportHttpError(showError, err, "Failed to delete the TTS template");
      },
    });

  const actions = (template: TtsTemplate) => (
    <Box sx={{ display: "flex", justifyContent: "flex-end", flexShrink: 0 }}>
      <IconButton aria-label={t("template_edit_named", { name: template.name })} onClick={() => setEditing(template)}>
        <Edit fontSize="small" />
      </IconButton>
      <IconButton
        aria-label={t("template_delete_named", { name: template.name })}
        color="error"
        onClick={() => setDeleting(template)}
      >
        <Delete fontSize="small" />
      </IconButton>
    </Box>
  );

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
      <Box
        sx={{
          display: "flex",
          flexDirection: { xs: "column", sm: "row" },
          alignItems: { xs: "flex-start", sm: "center" },
          justifyContent: "space-between",
          gap: 2,
        }}
      >
        <Typography variant="body2" color="text.secondary">
          {t("templates_intro")}
        </Typography>
        <Button variant="contained" startIcon={<Add />} onClick={() => setEditing("new")} sx={{ flexShrink: 0 }}>
          {t("template_new")}
        </Button>
      </Box>

      {templates.length === 0 ? (
        <Paper variant="outlined" sx={{ py: 6, px: 2, textAlign: "center", color: "text.secondary", borderRadius: 3 }}>
          {t("templates_empty")}
        </Paper>
      ) : isMobile ? (
        <MobileList>
          {templates.map((template) => (
            <Card key={template.id} variant="outlined">
              <CardContent sx={{ p: 2, "&:last-child": { pb: 2 }, display: "flex", alignItems: "center", gap: 1 }}>
                <Box sx={{ flex: 1, minWidth: 0 }}>
                  <Typography variant="subtitle1" noWrap sx={{ fontWeight: 600 }}>
                    {template.name}
                  </Typography>
                  <Box sx={{ display: "flex", alignItems: "center", gap: 1, mt: 0.5 }}>
                    <KindChip kind={template.kind} />
                    <Typography variant="caption" color="text.secondary">
                      {template.language}
                    </Typography>
                  </Box>
                </Box>
                {actions(template)}
              </CardContent>
            </Card>
          ))}
        </MobileList>
      ) : (
        <TableContainer component={Paper} variant="outlined" sx={{ borderRadius: 3 }}>
          <Table>
            <TableHead>
              <TableRow>
                <TableCell sx={{ fontWeight: 600 }}>{t("template_name")}</TableCell>
                <TableCell sx={{ fontWeight: 600 }}>{t("template_kind")}</TableCell>
                <TableCell sx={{ fontWeight: 600 }}>{t("template_language")}</TableCell>
                <TableCell />
              </TableRow>
            </TableHead>
            <TableBody>
              {templates.map((template) => (
                <TableRow key={template.id} hover>
                  <TableCell sx={{ fontWeight: 500, overflowWrap: "anywhere" }}>{template.name}</TableCell>
                  <TableCell>
                    <KindChip kind={template.kind} />
                  </TableCell>
                  <TableCell>{template.language}</TableCell>
                  <TableCell>{actions(template)}</TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </TableContainer>
      )}

      {editing && (
        <TemplateEditorDialog
          template={editing === "new" ? null : editing}
          onClose={() => setEditing(null)}
          onOpenPython={() => {
            setEditing(null);
            onOpenPython();
          }}
        />
      )}
      {deleting && (
        <ConfirmDialog
          title={t("template_delete_title")}
          message={t("template_delete_body", { name: deleting.name })}
          confirmLabel={deleteTemplate.isPending ? t("common:deleting") : t("common:delete")}
          pending={deleteTemplate.isPending}
          onConfirm={() => handleDelete(deleting)}
          onClose={closeDelete}
        >
          {isHttpError(deleteTemplate.error).code === ErrorCode.TTS_TEMPLATE_IN_USE && (
            <Alert severity="error">{t("template_in_use")}</Alert>
          )}
        </ConfirmDialog>
      )}
    </Box>
  );
}
