import i18n from "i18next";
import { ttsService } from "@/lib/services/tts";
import type { TtsKey } from "@/lib/tts-template-tags";
import type { PythonAssist, PythonAssistRequest } from "@/types/tts";
import { completeHandlebars, type HandlebarsSuggestion, hoverHandlebars } from "./handlebars-language";
import { type CancellationToken, type editor, languages, type Position } from "./monaco";
import { rangeBefore, toPlainMarkdown, toPythonSuggestions, toSignatureHelp } from "./python-language";
import { sharedRegistration } from "./shared-registration";

const RETRIGGER = { id: "editor.action.triggerSuggest", title: "" };

/** `null` when there is nothing to show: help that fails must not disturb typing. */
async function assist(
  action: PythonAssistRequest["action"],
  model: editor.ITextModel,
  { lineNumber, column }: Position,
  token: CancellationToken,
): Promise<PythonAssist | null> {
  if (token.isCancellationRequested) return null;
  try {
    const result = await ttsService.assistPython({ action, code: model.getValue(), line: lineNumber, column });
    return token.isCancellationRequested ? null : result;
  } catch {
    return null;
  }
}

function registerPython() {
  return [
    languages.registerCompletionItemProvider("python", {
      triggerCharacters: [".", "[", '"', "'", "("],
      async provideCompletionItems(model, position, _context, token) {
        const result = await assist("complete", model, position, token);
        return result && { suggestions: toPythonSuggestions(result.items, position, languages.CompletionItemKind) };
      },
    }),
    languages.registerSignatureHelpProvider("python", {
      signatureHelpTriggerCharacters: ["(", ","],
      signatureHelpRetriggerCharacters: [")"],
      async provideSignatureHelp(model, position, token) {
        const result = await assist("signature", model, position, token);
        if (!result?.signatures.length) return null;
        return { value: toSignatureHelp(result.signatures, result.active_parameter), dispose: () => {} };
      },
    }),
    languages.registerHoverProvider("python", {
      async provideHover(model, position, token) {
        const result = await assist("hover", model, position, token);
        return result?.hover ? { contents: [{ value: toPlainMarkdown(result.hover) }] } : null;
      },
    }),
  ];
}

function translate(key: TtsKey) {
  return i18n.t(key, { ns: "tts" });
}

function handlebarsKind(kind: HandlebarsSuggestion["kind"]): languages.CompletionItemKind {
  const kinds = languages.CompletionItemKind;
  return {
    field: kinds.Field,
    object: kinds.Struct,
    helper: kinds.Function,
    block: kinds.Snippet,
    keyword: kinds.Keyword,
  }[kind];
}

function registerHandlebars() {
  return [
    languages.registerCompletionItemProvider("handlebars", {
      triggerCharacters: ["{", "#", "/", ".", "(", " ", "@"],
      provideCompletionItems(model, position) {
        const text = model.getValue();
        const offset = model.getOffsetAt(position);
        const suggestions = completeHandlebars(text.slice(0, offset), text.slice(offset));
        return {
          suggestions: suggestions.map((item, index) => ({
            label: { label: item.label, description: item.description && translate(item.description) },
            kind: handlebarsKind(item.kind),
            detail: item.live ? translate("assist_live") : undefined,
            insertText: item.insertText,
            insertTextRules: item.isSnippet ? languages.CompletionItemInsertTextRule.InsertAsSnippet : undefined,
            sortText: String(index).padStart(3, "0"),
            range: rangeBefore(position, item.replaceLength),
            command: item.retrigger ? RETRIGGER : undefined,
          })),
        };
      },
    }),
    languages.registerHoverProvider("handlebars", {
      provideHover(model, position) {
        const hover = hoverHandlebars(model.getValue(), model.getOffsetAt(position));
        if (!hover) return null;
        const start = model.getPositionAt(hover.start);
        const end = model.getPositionAt(hover.end);
        const lines = [`**\`${hover.label}\`** ${translate(hover.description)}`];
        if (hover.sample) lines.push(i18n.t("assist_example", { ns: "tts", value: `\`${hover.sample}\`` }));
        if (hover.live) lines.push(`_${translate("assist_live")}_`);
        return {
          contents: lines.map((value) => ({ value })),
          range: {
            startLineNumber: start.lineNumber,
            startColumn: start.column,
            endLineNumber: end.lineNumber,
            endColumn: end.column,
          },
        };
      },
    }),
  ];
}

/** Enables the help for a language; the returned function ends it. */
export const acquireLanguage = {
  python: sharedRegistration(registerPython),
  handlebars: sharedRegistration(registerHandlebars),
};
