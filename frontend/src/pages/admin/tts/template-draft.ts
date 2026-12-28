import type { SaveTtsTemplate, TtsTemplate, TtsTemplateKind, TtsVoices } from "@/types/tts";
import { PROVIDERS } from "./providers";

/** What is typed into the form of a template. */
export interface TemplateDraft {
  name: string;
  kind: TtsTemplateKind;
  /** One text per kind, so switching back and forth loses nothing. */
  contents: Record<TtsTemplateKind, string>;
  language: string;
  voices: TtsVoices;
}

export function createDraft(template: TtsTemplate | null, uiLanguage: string): TemplateDraft {
  const contents = { handlebars: "", python: "" };
  if (!template) {
    const language = uiLanguage.startsWith("pl") ? "pl-PL" : "en-US";
    return { name: "", kind: "handlebars", contents, language, voices: {} };
  }
  const { name, kind, content, language, voices } = template;
  return { name, kind, contents: { ...contents, [kind]: content }, language, voices };
}

export function toRequest(draft: TemplateDraft): SaveTtsTemplate {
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

/** Whether there is something to read, and a language to read it in. */
export function isReadable(draft: TemplateDraft): boolean {
  return draft.contents[draft.kind].trim() !== "" && draft.language.trim() !== "";
}
