import type { IPosition, IRange, languages } from "monaco-editor/editor";
import type { PythonSignature, PythonSuggestion, PythonSuggestionKind } from "@/types/tts";

const KIND_NAMES = {
  module: "Module",
  class: "Class",
  function: "Function",
  property: "Property",
  param: "Variable",
  variable: "Variable",
  keyword: "Keyword",
  key: "Field",
} as const satisfies Record<PythonSuggestionKind, keyof typeof languages.CompletionItemKind>;

/** The `length` characters before the cursor. */
export function rangeBefore({ lineNumber, column }: IPosition, length: number): IRange {
  return {
    startLineNumber: lineNumber,
    startColumn: Math.max(1, column - length),
    endLineNumber: lineNumber,
    endColumn: column,
  };
}

export function toPythonSuggestions(
  items: PythonSuggestion[],
  position: IPosition,
  kinds: Pick<typeof languages.CompletionItemKind, (typeof KIND_NAMES)[PythonSuggestionKind]>,
): languages.CompletionItem[] {
  return items.map((item, index) => ({
    label: item.label,
    kind: kinds[KIND_NAMES[item.kind]],
    detail: item.detail,
    documentation: item.documentation,
    insertText: item.insert_text,
    // Matched against the replaced text, which may hold the quote of a key.
    filterText: item.insert_text,
    // The server already puts the likely names first.
    sortText: String(index).padStart(5, "0"),
    range: rangeBefore(position, item.replace_length),
  }));
}

export function toSignatureHelp(signatures: PythonSignature[], activeParameter: number): languages.SignatureHelp {
  return {
    signatures: signatures.map(({ label, documentation, parameters }) => ({
      label,
      documentation,
      parameters: parameters.map((parameter) => ({ label: parameter })),
    })),
    activeSignature: 0,
    activeParameter,
  };
}

/** Shows server text as is: docstrings are not Markdown. */
export function toPlainMarkdown(text: string): string {
  const longestFence = Math.max(2, ...Array.from(text.matchAll(/`+/g), ([ticks]) => ticks.length));
  const fence = "`".repeat(longestFence + 1);
  return `${fence}text\n${text}\n${fence}`;
}
