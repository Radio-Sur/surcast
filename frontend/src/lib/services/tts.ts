import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type {
  PythonAssist,
  PythonAssistRequest,
  PythonStatus,
  SaveTtsRule,
  SaveTtsSettings,
  SaveTtsTemplate,
  TtsConflictRequest,
  TtsConflicts,
  TtsPlacement,
  TtsPreview,
  TtsPreviewRequest,
  TtsProvider,
  TtsRule,
  TtsSettings,
  TtsTemplate,
  TtsTemplateOption,
  TtsVoice,
} from "@/types/tts";

export function createTtsService(client: HttpClient) {
  return {
    settings: () => client.get<TtsSettings>("/admin/tts/settings"),
    saveSettings: (data: SaveTtsSettings) => client.put<TtsSettings>("/admin/tts/settings", data),
    voices: (provider: TtsProvider) => client.get<TtsVoice[]>(`/admin/tts/voices/${provider}`),

    templates: () => client.get<TtsTemplate[]>("/admin/tts/templates"),
    createTemplate: (data: SaveTtsTemplate) => client.post<TtsTemplate>("/admin/tts/templates", data),
    updateTemplate: (id: string, data: SaveTtsTemplate) => client.put<TtsTemplate>(`/admin/tts/templates/${id}`, data),
    deleteTemplate: (id: string) => client.delete(`/admin/tts/templates/${id}`),
    preview: (data: TtsPreviewRequest) => client.post<TtsPreview>("/admin/tts/preview", data),
    conflicts: (data: TtsConflictRequest) => client.post<TtsConflicts>("/admin/tts/conflicts", data),

    python: () => client.get<PythonStatus>("/admin/tts/python"),
    setupPython: () => client.post<void>("/admin/tts/python/setup"),
    installPackage: (requirement: string) => client.post<void>("/admin/tts/python/packages", { requirement }),
    removePackage: (name: string) => client.delete(`/admin/tts/python/packages/${encodeURIComponent(name)}`),
    assistPython: (data: PythonAssistRequest) => client.post<PythonAssist>("/admin/tts/python/assist", data),

    rules: (stationId: string) => client.get<TtsRule[]>(`/stations/${stationId}/tts/rules`),
    createRule: (stationId: string, data: SaveTtsRule) =>
      client.post<TtsRule>(`/stations/${stationId}/tts/rules`, data),
    updateRule: (stationId: string, ruleId: string, data: SaveTtsRule) =>
      client.put<TtsRule>(`/stations/${stationId}/tts/rules/${ruleId}`, data),
    deleteRule: (stationId: string, ruleId: string) => client.delete(`/stations/${stationId}/tts/rules/${ruleId}`),
    templateOptions: (stationId: string) => client.get<TtsTemplateOption[]>(`/stations/${stationId}/tts/templates`),
    insertBlock: (
      stationId: string,
      data: { template_id: string; queue_item_id?: string | null; placement?: TtsPlacement },
    ) => client.post<{ id: string }>(`/stations/${stationId}/tts/blocks`, data),
    regenerateBlock: (stationId: string, itemId: string) =>
      client.post<void>(`/stations/${stationId}/tts/blocks/${itemId}/regenerate`),
  };
}

export const ttsService = createTtsService(httpClient);
