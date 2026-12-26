export type TtsTemplateKind = "handlebars" | "python";
export type TtsProvider = "elevenlabs" | "edge" | "gtts";
export type TtsTrigger = "song" | "playlist_start" | "playlist_end" | "schedule";
export type TtsPlacement = "before" | "after";
export type TtsPregenerate = "none" | "songs_ahead" | "playlist";
export type TtsBlockStatus = "pending" | "rendering" | "ready" | "failed";
export type TtsVoices = Partial<Record<TtsProvider, string>>;

export interface TtsTemplate {
  id: string;
  name: string;
  kind: TtsTemplateKind;
  content: string;
  /** BCP-47 tag, e.g. `pl-PL`. */
  language: string;
  voices: TtsVoices;
  created_at: string;
  updated_at: string;
}

export type SaveTtsTemplate = Pick<TtsTemplate, "name" | "kind" | "content" | "language" | "voices">;

export type TtsTemplateOption = Pick<TtsTemplate, "id" | "name" | "kind">;

export interface TtsRule {
  id: string;
  station_id: string;
  template_id: string;
  name: string;
  enabled: boolean;
  trigger: TtsTrigger;
  placement: TtsPlacement;
  playlist_id: string | null;
  match_title: string;
  match_artist: string;
  match_album: string;
  every_n: number;
  /** 0 = Monday ... 6 = Sunday; empty = every day. */
  days: number[];
  /** `HH:MM:SS` */
  times: string[];
  window_start: string | null;
  window_end: string | null;
  pregenerate: TtsPregenerate;
  pregenerate_songs: number;
  created_at: string;
  updated_at: string;
}

export type SaveTtsRule = Omit<TtsRule, "id" | "station_id" | "created_at" | "updated_at">;

export interface TtsProviderSettings {
  provider: TtsProvider;
  enabled: boolean;
  has_api_key: boolean;
  voice: string;
  model: string;
}

/** `providers` is ordered: the first one is tried first. */
export interface TtsSettings {
  retention_hours: number;
  script_timeout_seconds: number;
  providers: TtsProviderSettings[];
}

export interface SaveTtsProvider {
  provider: TtsProvider;
  enabled: boolean;
  voice: string;
  model: string;
  /** Absent keeps the stored key, an empty string removes it. */
  api_key?: string;
}

export interface SaveTtsSettings {
  retention_hours: number;
  script_timeout_seconds: number;
  providers: SaveTtsProvider[];
}

export interface TtsVoice {
  id: string;
  name: string;
  language: string;
}

export interface TtsPreviewRequest {
  kind: TtsTemplateKind;
  content: string;
  language: string;
  voices: TtsVoices;
  synthesize: boolean;
}

export interface TtsPreview {
  text: string | null;
  error: string | null;
  provider: TtsProvider | null;
  /** `data:audio/mpeg;base64,...` */
  audio: string | null;
  failures: { provider: TtsProvider; message: string }[];
}

export type TtsConflictRequest = Pick<TtsRule, "template_id" | "trigger" | "placement" | "playlist_id" | "pregenerate">;

export interface TtsConflicts {
  /** Offending tags, or the markers `python`, `schedule`, `playlist`. */
  conflicts: string[];
}

export type PythonState = "missing" | "installing" | "ready" | "failed";

export interface PythonPackage {
  name: string;
  version: string;
  builtin: boolean;
  requested: boolean;
}

export interface PythonStatus {
  state: PythonState;
  python_version: string | null;
  packages: PythonPackage[];
  error: string | null;
}

/** TTS part of a queue item (`kind: "tts"`). */
export interface QueueTts {
  template_id: string;
  rule_id: string | null;
  anchor_item_id: string | null;
  placement: TtsPlacement;
  status: TtsBlockStatus;
  text: string | null;
  provider: TtsProvider | null;
  error: string | null;
}

export type PythonSuggestionKind =
  | "module"
  | "class"
  | "function"
  | "property"
  | "param"
  | "variable"
  | "keyword"
  | "key";

export interface PythonAssistRequest {
  action: "complete" | "hover" | "signature" | "check";
  code: string;
  /** 1-based; ignored by `check`. */
  line: number;
  column: number;
}

export interface PythonSuggestion {
  label: string;
  kind: PythonSuggestionKind;
  detail: string;
  documentation: string;
  insert_text: string;
  /** Characters before the cursor that `insert_text` replaces. */
  replace_length: number;
}

export interface PythonSignature {
  label: string;
  documentation: string;
  parameters: string[];
}

export interface CodeProblem {
  line: number;
  column: number;
  end_line: number;
  end_column: number;
  message: string;
}

/** Fields that do not belong to the requested action are empty. */
export interface PythonAssist {
  /** False while the Python environment is not ready. */
  available: boolean;
  items: PythonSuggestion[];
  hover: string | null;
  signatures: PythonSignature[];
  active_parameter: number;
  problems: CodeProblem[];
}
