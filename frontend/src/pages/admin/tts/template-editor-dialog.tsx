import Close from "@mui/icons-material/Close";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import IconButton from "@mui/material/IconButton";
import TextField from "@mui/material/TextField";
import ToggleButton from "@mui/material/ToggleButton";
import ToggleButtonGroup from "@mui/material/ToggleButtonGroup";
import Typography from "@mui/material/Typography";
import { useId, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { CodeEditor, type CodeEditorHandle } from "@/components/code-editor";
import { templateProblem } from "@/components/code-editor/handlebars-language";
import { useDebouncedValue } from "@/hooks/use-debounced-value";
import { usePythonCheck, useSaveTtsTemplate, useTtsPreview, useTtsTemplateError } from "@/hooks/use-tts";
import { ErrorCode } from "@/lib/error-codes";
import { isHttpError } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { TtsTemplate, TtsTemplateKind } from "@/types/tts";
import { ConfirmDialog } from "./confirm-dialog";
import { LanguageField } from "./language-field";
import { TagPanel } from "./tag-panel";
import { createDraft, isReadable, type TemplateDraft, toRequest } from "./template-draft";
import { TemplatePreview } from "./template-preview";
import { VoiceFields } from "./voice-fields";

const CHECK_DELAY_MS = 500;

/** Creates a template, or edits the given one. Mount it to open it. */
export function TemplateEditorDialog({
  template,
  onClose,
  onOpenPython,
}: {
  template: TtsTemplate | null;
  onClose: () => void;
  onOpenPython: () => void;
}) {
  const { t, i18n } = useTranslation(["tts", "common"]);
  const { showSnackbar, showError } = useSnackbar();
  const save = useSaveTtsTemplate();
  const preview = useTtsPreview();
  const titleId = useId();
  const editorRef = useRef<CodeEditorHandle>(null);
  const [initial] = useState(() => createDraft(template, i18n.language));
  const [draft, setDraft] = useState(initial);
  /** Where to go once the user agrees to lose the changes. */
  const [leaving, setLeaving] = useState<(() => void) | null>(null);

  const isPython = draft.kind === "python";
  const content = draft.contents[draft.kind];
  const canPreview = isReadable(draft);

  const contentLabel = t(isPython ? "template_script" : "template_content");

  const checked = useDebouncedValue(draft, CHECK_DELAY_MS);
  const isCurrent = checked.kind === draft.kind;
  const checkedContent = checked.contents[checked.kind];
  const templateCheck =
    isCurrent && !isPython && checkedContent.trim() !== "" && checked.language.trim() !== ""
      ? {
          kind: checked.kind,
          content: checkedContent,
          language: checked.language.trim(),
          voices: {},
          synthesize: false,
        }
      : null;
  const templateErrorQuery = useTtsTemplateError(templateCheck);
  const templateError = (templateCheck && templateErrorQuery.data) || null;
  const pythonCheck = usePythonCheck(isCurrent && isPython ? checkedContent : null);
  const scriptProblems = pythonCheck.data?.problems;
  const problems = useMemo(() => {
    if (isPython) return scriptProblems ?? [];
    return templateError ? [templateProblem(templateError, checkedContent)] : [];
  }, [isPython, scriptProblems, templateError, checkedContent]);

  const update = (changes: Partial<TemplateDraft>) => setDraft((previous) => ({ ...previous, ...changes }));
  const setContent = (value: string) =>
    setDraft((previous) => ({ ...previous, contents: { ...previous.contents, [previous.kind]: value } }));

  const runPreview = (synthesize: boolean) => {
    const { name: _, ...request } = toRequest(draft);
    preview.mutate(
      { ...request, synthesize },
      { onError: (error) => reportHttpError(showError, error, "Failed to preview the TTS template") },
    );
  };

  const handleSave = () => {
    save.mutate(
      { id: template?.id, data: toRequest(draft) },
      {
        onSuccess: () => {
          showSnackbar(t("template_saved"), "success");
          onClose();
        },
        onError: (error) => reportHttpError(showError, error, "Failed to save the TTS template"),
      },
    );
  };

  const leave = (go: () => void) => {
    if (draft === initial) go();
    else setLeaving(() => go);
  };
  const requestClose = () => leave(onClose);

  return (
    <Dialog open fullScreen onClose={requestClose} aria-labelledby={titleId}>
      <DialogTitle id={titleId} sx={{ pr: 7 }}>
        {t(template ? "template_edit" : "template_new")}
      </DialogTitle>
      <IconButton
        aria-label={t("common:close")}
        onClick={requestClose}
        sx={{ position: "absolute", right: 12, top: 12 }}
      >
        <Close />
      </IconButton>
      <DialogContent dividers sx={{ px: { xs: 2, sm: 3 } }}>
        <Box
          sx={{
            display: "grid",
            gap: 3,
            maxWidth: 1400,
            mx: "auto",
            gridTemplateColumns: { xs: "minmax(0, 1fr)", md: "minmax(0, 1fr) 360px" },
            gridTemplateRows: { md: "auto 1fr" },
          }}
        >
          <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
            <Box sx={{ display: "grid", gap: 2, gridTemplateColumns: { xs: "minmax(0, 1fr)", sm: "2fr 1fr" } }}>
              <TextField
                autoFocus
                required
                size="small"
                label={t("template_name")}
                value={draft.name}
                onChange={(e) => update({ name: e.target.value })}
                slotProps={{ htmlInput: { maxLength: 255 } }}
              />
              <LanguageField value={draft.language} onChange={(language) => update({ language })} />
            </Box>
            <ToggleButtonGroup
              exclusive
              size="small"
              aria-label={t("template_kind")}
              sx={{ "& .MuiToggleButton-root": { textTransform: "none", px: 2 } }}
              value={draft.kind}
              onChange={(_, kind: TtsTemplateKind | null) => kind && update({ kind })}
            >
              <ToggleButton value="handlebars">Handlebars</ToggleButton>
              <ToggleButton value="python">Python</ToggleButton>
            </ToggleButtonGroup>
            <Box sx={{ display: "flex", flexDirection: "column", gap: 1 }}>
              <Typography variant="subtitle1" component="h3" sx={{ fontWeight: 600 }}>
                {contentLabel}
              </Typography>
              <CodeEditor
                key={draft.kind}
                ref={editorRef}
                language={draft.kind}
                defaultValue={content}
                onChange={setContent}
                label={contentLabel}
                placeholder={
                  isPython
                    ? undefined
                    : t("template_content_placeholder", { artist: "{{next.artist}}", title: "{{next.title}}" })
                }
                problems={problems}
              />
              <Typography
                role="status"
                variant="body2"
                color="error"
                sx={{ fontFamily: "monospace", whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}
              >
                {isPython
                  ? problems.map(({ line, message }) => t("editor_problem", { line, message })).join("\n")
                  : templateError}
              </Typography>
              <Typography variant="caption" color="text.secondary">
                {isPython && `${t("template_script_help")} `}
                {t("editor_keyboard_hint")}
              </Typography>
              {isPython && pythonCheck.data?.available === false && (
                <Alert
                  severity="info"
                  action={
                    <Button size="small" color="inherit" onClick={() => leave(onOpenPython)}>
                      {t("editor_open_python")}
                    </Button>
                  }
                >
                  {t("editor_no_assist")}
                </Alert>
              )}
            </Box>
            {isHttpError(save.error).code === ErrorCode.TTS_PREGENERATE_CONFLICT && (
              <Alert severity="error">{t("template_pregenerate_conflict")}</Alert>
            )}
          </Box>

          <Box component="aside" sx={{ gridRow: { md: "1 / span 2" }, gridColumn: { md: 2 }, minWidth: 0 }}>
            <TagPanel kind={draft.kind} onInsert={(text) => editorRef.current?.insert(text)} />
          </Box>

          <Box sx={{ display: "flex", flexDirection: "column", gap: 3, minWidth: 0 }}>
            <TemplatePreview
              result={preview.data}
              synthesize={preview.variables?.synthesize ?? false}
              pending={preview.isPending}
              disabled={!canPreview}
              onRun={runPreview}
            />
            <Box>
              <Typography variant="subtitle1" component="h3" sx={{ fontWeight: 600 }}>
                {t("voices_title")}
              </Typography>
              <Typography variant="body2" color="text.secondary" sx={{ mb: 2 }}>
                {t("voices_help")}
              </Typography>
              <VoiceFields language={draft.language} voices={draft.voices} onChange={(voices) => update({ voices })} />
            </Box>
          </Box>
        </Box>
      </DialogContent>
      <DialogActions sx={{ px: 3, py: 2, pb: "calc(16px + env(safe-area-inset-bottom))" }}>
        <Button onClick={requestClose}>{t("common:cancel")}</Button>
        <Button variant="contained" onClick={handleSave} disabled={!canPreview || !draft.name.trim() || save.isPending}>
          {save.isPending ? t("common:saving") : t("common:save")}
        </Button>
      </DialogActions>
      {leaving && (
        <ConfirmDialog
          title={t("discard_title")}
          message={t("discard_body")}
          confirmLabel={t("discard")}
          cancelLabel={t("keep_editing")}
          onConfirm={leaving}
          onClose={() => setLeaving(null)}
        />
      )}
    </Dialog>
  );
}
