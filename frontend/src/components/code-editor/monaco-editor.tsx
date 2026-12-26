import Box from "@mui/material/Box";
import { rgbToHex, useTheme } from "@mui/material/styles";
import { useEffect, useImperativeHandle, useRef } from "react";
import { fitTag } from "./handlebars-language";
import { type CodeEditorProps, EDITOR_HEIGHT } from "./index";
import { editor, MarkerSeverity } from "./monaco";
import { acquireLanguage } from "./providers";

const THEME = "surcast";

export default function MonacoEditor(props: CodeEditorProps) {
  const { ref, problems } = props;
  const theme = useTheme();
  const containerRef = useRef<HTMLDivElement>(null);
  const editorRef = useRef<editor.IStandaloneCodeEditor | null>(null);
  const propsRef = useRef(props);
  propsRef.current = props;

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const { language, defaultValue, label, placeholder } = propsRef.current;
    const releaseLanguage = acquireLanguage[language]();
    const model = editor.createModel(defaultValue, language);
    model.setEOL(editor.EndOfLineSequence.LF);
    model.updateOptions({ tabSize: 4, insertSpaces: true });
    const instance = editor.create(container, {
      model,
      ariaLabel: label,
      // Enter behind a word that is already complete starts a new line.
      acceptSuggestionOnEnter: "smart",
      placeholder,
      automaticLayout: true,
      // Suggestions may leave the editor, but not the dialog's stacking context.
      fixedOverflowWidgets: true,
      fontSize: 14,
      minimap: { enabled: false },
      lineNumbersMinChars: 3,
      folding: false,
      padding: { top: 12, bottom: 12 },
      quickSuggestions: { other: true, strings: true, comments: false },
      renderLineHighlight: "none",
      scrollBeyondLastLine: false,
      // The page keeps scrolling at the edges of the text.
      scrollbar: { alwaysConsumeMouseWheel: false },
      wordBasedSuggestions: "off",
      wordWrap: "on",
    });
    const changes = model.onDidChangeContent(() => propsRef.current.onChange(model.getValue()));
    editorRef.current = instance;
    return () => {
      editorRef.current = null;
      changes.dispose();
      instance.dispose();
      model.dispose();
      releaseLanguage();
    };
  }, []);

  useEffect(() => {
    const isDark = theme.palette.mode === "dark";
    editor.defineTheme(THEME, {
      base: isDark ? "vs-dark" : "vs",
      inherit: true,
      rules: [],
      colors: { "editor.background": rgbToHex(theme.palette.background.paper) },
    });
    editor.setTheme(THEME);
  }, [theme]);

  useEffect(() => {
    const model = editorRef.current?.getModel();
    if (!model) return;
    const markers = problems.map((problem) => ({
      severity: MarkerSeverity.Error,
      message: problem.message,
      startLineNumber: problem.line,
      startColumn: problem.column,
      endLineNumber: problem.end_line,
      endColumn: problem.end_column,
    }));
    editor.setModelMarkers(model, "surcast", markers);
  }, [problems]);

  useImperativeHandle(
    ref,
    () => ({
      insert: (text) => {
        const instance = editorRef.current;
        const model = instance?.getModel();
        const range = instance?.getSelection();
        if (!instance || !model || !range) return;
        const content = model.getValue();
        const before = content.slice(0, model.getOffsetAt(range.getStartPosition()));
        const after = content.slice(model.getOffsetAt(range.getEndPosition()));
        const fitted = propsRef.current.language === "handlebars" ? fitTag(text, before, after) : text;
        instance.pushUndoStop();
        instance.executeEdits("insert", [{ range, text: fitted, forceMoveMarkers: true }]);
        instance.pushUndoStop();
        instance.focus();
      },
    }),
    [],
  );

  return (
    <Box
      ref={containerRef}
      sx={{
        height: EDITOR_HEIGHT,
        minHeight: 160,
        resize: "vertical",
        overflow: "hidden",
        border: 1,
        borderColor: "divider",
        borderRadius: 1,
        "&:focus-within": { borderColor: "primary.main" },
      }}
    />
  );
}
