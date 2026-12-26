import Close from "@mui/icons-material/Close";
import Alert from "@mui/material/Alert";
import Autocomplete from "@mui/material/Autocomplete";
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
import type { SaveTtsTemplate, TtsTemplate, TtsTemplateKind, TtsVoices } from "@/types/tts";
import { ConfirmDialog } from "./confirm-dialog";
import { PROVIDER_NAMES, PROVIDERS } from "./providers";
import { TagPanel } from "./tag-panel";
import { TemplatePreview } from "./template-preview";
import { VoiceField } from "./voice-field";

const LANGUAGES = [
  "pl-PL",
  "en-US",
  "en-GB",
  "cs-CZ",
  "de-DE",
  "es-ES",
  "fr-FR",
  "it-IT",
  "nl-NL",
  "pt-BR",
  "pt-PT",
  "sk-SK",
  "sv-SE",
  "uk-UA",
];

const CHECK_DELAY_MS = 500;

interface Draft {
  name: string;
  kind: TtsTemplateKind;
  /** One text per kind, so switching back and forth loses nothing. */
  contents: Record<TtsTemplateKind, string>;
  language: string;
  voices: TtsVoices;
}

function createDraft(template: TtsTemplate | null, uiLanguage: string): Draft {
  const contents = { handlebars: "", python: "" };
  if (!template) {
    const language = uiLanguage.startsWith("pl") ? "pl-PL" : "en-US";
    return { name: "", kind: "handlebars", contents, language, voices: {} };
  }
  const { name, kind, content, language, voices } = template;
  return { name, kind, contents: { ...contents, [kind]: content }, language, voices };
}

function toRequest(draft: Draft): SaveTtsTemplate {
  const voices: TtsVoices = {};
  for (const provider of PROVIDERS) {
    const voice = draft.voices[provider]?.trim();
    if (voice) voices[provider] = voice;
  }
  return {
    name: draft.name.trim(),
    kind: draft.kind,
    content: draft.contents[draft.kind],
    language: draft.language.trim(),
    voices,
  };
}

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
  const languageNames = useMemo(() => new Intl.DisplayNames([i18n.language], { type: "language" }), [i18n.language]);

  const isPython = draft.kind === "python";
  const content = draft.contents[draft.kind];
  const canPreview = content.trim() !== "" && draft.language.trim() !== "";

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

  const update = (changes: Partial<Draft>) => setDraft((previous) => ({ ...previous, ...changes }));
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
              <Autocomplete
                freeSolo
                forcePopupIcon
                openText={t("common:open")}
                closeText={t("common:close")}
                size="small"
                options={LANGUAGES}
                value={draft.language || null}
                inputValue={draft.language}
                onInputChange={(_, language) => update({ language })}
                renderOption={({ key, ...props }, language) => (
                  <Box component="li" key={key} {...props} sx={{ gap: 1 }}>
                    {languageNames.of(language)}
                    <Typography variant="caption" color="text.secondary">
                      {language}
                    </Typography>
                  </Box>
                )}
                renderInput={(params) => (
                  <TextField
                    {...params}
                    required
                    label={t("template_language")}
                    helperText={t("template_language_help")}
                  />
                )}
              />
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
              <Box
                sx={{ display: "grid", gap: 2, gridTemplateColumns: { xs: "minmax(0, 1fr)", sm: "repeat(3, 1fr)" } }}
              >
                {PROVIDERS.map((provider) => (
                  <VoiceField
                    key={provider}
                    provider={provider}
                    language={draft.language}
                    label={t("voice_of", { provider: PROVIDER_NAMES[provider] })}
                    value={draft.voices[provider] ?? ""}
                    onChange={(voice) =>
                      setDraft((previous) => ({ ...previous, voices: { ...previous.voices, [provider]: voice } }))
                    }
                  />
                ))}
              </Box>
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
