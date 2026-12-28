import ExpandMore from "@mui/icons-material/ExpandMore";
import Accordion from "@mui/material/Accordion";
import AccordionDetails from "@mui/material/AccordionDetails";
import AccordionSummary from "@mui/material/AccordionSummary";
import Box from "@mui/material/Box";
import TextField from "@mui/material/TextField";
import ToggleButton from "@mui/material/ToggleButton";
import ToggleButtonGroup from "@mui/material/ToggleButtonGroup";
import Typography from "@mui/material/Typography";
import { type ReactNode, useRef } from "react";
import { useTranslation } from "react-i18next";
import { CodeEditor, type CodeEditorHandle } from "@/components/code-editor";
import { usePermissions } from "@/hooks/use-permissions";
import { useTtsPreview } from "@/hooks/use-tts";
import { reportHttpError } from "@/lib/report-error";
import { LanguageField } from "@/pages/admin/tts/language-field";
import { TagPanel } from "@/pages/admin/tts/tag-panel";
import { isReadable, type TemplateDraft, toRequest } from "@/pages/admin/tts/template-draft";
import { TemplatePreview } from "@/pages/admin/tts/template-preview";
import { VoiceFields } from "@/pages/admin/tts/voice-fields";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { TtsTemplateKind } from "@/types/tts";

function Section({ title, children }: { title: string; children: ReactNode }) {
  return (
    <Accordion variant="outlined" disableGutters slotProps={{ transition: { unmountOnExit: true } }}>
      <AccordionSummary expandIcon={<ExpandMore />}>
        <Typography variant="body2" sx={{ fontWeight: 600 }}>
          {title}
        </Typography>
      </AccordionSummary>
      <AccordionDetails>{children}</AccordionDetails>
    </Accordion>
  );
}

/**
 * A text that is read once and saved nowhere. Scripts, voices and the preview
 * are for administrators, like those of templates.
 */
export function OneOffFields({
  draft,
  onChange,
}: {
  draft: TemplateDraft;
  onChange: (changes: Partial<TemplateDraft>) => void;
}) {
  const { t } = useTranslation(["tts-rules", "tts"]);
  const { isAdmin } = usePermissions();
  const { showError } = useSnackbar();
  const preview = useTtsPreview();
  const textRef = useRef<HTMLTextAreaElement>(null);
  const editorRef = useRef<CodeEditorHandle>(null);
  const isPython = draft.kind === "python";
  const content = draft.contents[draft.kind];

  const setContent = (value: string) => onChange({ contents: { ...draft.contents, [draft.kind]: value } });

  const insertTag = (tag: string) => {
    if (isPython) return editorRef.current?.insert(tag);
    const field = textRef.current;
    if (!field) return;
    field.setRangeText(tag, field.selectionStart, field.selectionEnd, "end");
    setContent(field.value);
    field.focus();
  };

  const runPreview = (synthesize: boolean) => {
    const { name: _, ...request } = toRequest(draft);
    preview.mutate(
      { ...request, synthesize },
      { onError: (error) => reportHttpError(showError, error, "Failed to preview the TTS text") },
    );
  };

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
      {isAdmin && (
        <ToggleButtonGroup
          exclusive
          size="small"
          aria-label={t("tts:template_kind")}
          sx={{ "& .MuiToggleButton-root": { textTransform: "none", px: 2 } }}
          value={draft.kind}
          onChange={(_, kind: TtsTemplateKind | null) => kind && onChange({ kind })}
        >
          <ToggleButton value="handlebars">{t("tts:template_content")}</ToggleButton>
          <ToggleButton value="python">Python</ToggleButton>
        </ToggleButtonGroup>
      )}
      {isPython ? (
        <Box>
          <CodeEditor
            ref={editorRef}
            language="python"
            defaultValue={content}
            onChange={setContent}
            label={t("tts:template_script")}
            problems={[]}
          />
          <Typography variant="caption" color="text.secondary">
            {t("tts:template_script_help")}
          </Typography>
        </Box>
      ) : (
        <TextField
          autoFocus
          required
          multiline
          minRows={3}
          maxRows={12}
          label={t("one_off_text")}
          placeholder={t("one_off_placeholder", { title: "{{next.title}}" })}
          helperText={t("one_off_hint")}
          value={content}
          onChange={(e) => setContent(e.target.value)}
          inputRef={textRef}
        />
      )}
      <Box sx={{ display: "grid", gap: 2, gridTemplateColumns: { xs: "minmax(0, 1fr)", sm: "1fr 1fr" } }}>
        <TextField
          size="small"
          label={t("one_off_name")}
          helperText={t(isPython ? "one_off_name_hint_script" : "one_off_name_hint")}
          value={draft.name}
          onChange={(e) => onChange({ name: e.target.value })}
          slotProps={{ htmlInput: { maxLength: 255 } }}
        />
        <LanguageField value={draft.language} onChange={(language) => onChange({ language })} />
      </Box>
      <Box>
        <Section title={t("one_off_tags")}>
          <TagPanel kind={draft.kind} onInsert={insertTag} />
        </Section>
        {isAdmin && (
          <Section title={t("one_off_voices")}>
            <Typography variant="body2" color="text.secondary" sx={{ mb: 2 }}>
              {t("tts:voices_help")}
            </Typography>
            <VoiceFields language={draft.language} voices={draft.voices} onChange={(voices) => onChange({ voices })} />
          </Section>
        )}
      </Box>
      {isAdmin && (
        <TemplatePreview
          result={preview.data}
          synthesize={preview.variables?.synthesize ?? false}
          pending={preview.isPending}
          disabled={!isReadable(draft)}
          onRun={runPreview}
        />
      )}
    </Box>
  );
}
