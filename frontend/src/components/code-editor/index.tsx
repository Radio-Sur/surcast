import Skeleton from "@mui/material/Skeleton";
import i18n from "i18next";
import { lazy, type Ref, Suspense } from "react";
import type { CodeProblem, TtsTemplateKind } from "@/types/tts";

export interface CodeEditorHandle {
  /** Replaces the selection, or inserts at the cursor, and takes the focus. */
  insert: (text: string) => void;
}

export interface CodeEditorProps {
  ref?: Ref<CodeEditorHandle>;
  language: TtsTemplateKind;
  /** The editor owns the text afterwards; remount it to load another one. */
  defaultValue: string;
  onChange: (value: string) => void;
  label: string;
  placeholder?: string;
  problems: CodeProblem[];
}

export const EDITOR_HEIGHT = { xs: 320, md: 440 };

const MonacoEditor = lazy(async () => {
  // Monaco reads its own translations once, while it loads.
  if (i18n.language.startsWith("pl")) await import("monaco-editor/nls/lang/pl");
  return import("./monaco-editor");
});

export function CodeEditor(props: CodeEditorProps) {
  return (
    <Suspense fallback={<Skeleton variant="rounded" sx={{ height: EDITOR_HEIGHT }} />}>
      <MonacoEditor {...props} />
    </Suspense>
  );
}
