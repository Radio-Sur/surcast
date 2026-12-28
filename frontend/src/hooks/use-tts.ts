import { keepPreviousData, skipToken, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ttsService } from "@/lib/services/tts";
import type {
  InsertTtsRequest,
  SaveTtsRule,
  SaveTtsSettings,
  SaveTtsTemplate,
  TtsConflictRequest,
  TtsPreviewRequest,
  TtsProvider,
} from "@/types/tts";

const PYTHON_POLL_MS = 2_000;

export function useTtsSettings() {
  return useQuery({
    queryKey: ["tts", "settings"],
    queryFn: () => ttsService.settings(),
  });
}

export function useSaveTtsSettings() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: (data: SaveTtsSettings) => ttsService.saveSettings(data),
    onSuccess: (saved) => {
      queryClient.setQueryData(["tts", "settings"], saved);
      // The voice list depends on the stored API key.
      queryClient.invalidateQueries({ queryKey: ["tts", "voices"] });
    },
  });
}

export function useTtsVoices(provider: TtsProvider, enabled: boolean) {
  return useQuery({
    queryKey: ["tts", "voices", provider],
    queryFn: () => ttsService.voices(provider),
    enabled,
    retry: false,
    staleTime: 300_000,
  });
}

export function useTtsTemplates() {
  return useQuery({
    queryKey: ["tts", "templates"],
    queryFn: () => ttsService.templates(),
  });
}

/** Creates a template, or updates the one with the given `id`. */
export function useSaveTtsTemplate() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: ({ id, data }: { id?: string; data: SaveTtsTemplate }) =>
      id ? ttsService.updateTemplate(id, data) : ttsService.createTemplate(data),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["tts", "templates"] });
      queryClient.invalidateQueries({ queryKey: ["tts", "template-options"] });
      queryClient.invalidateQueries({ queryKey: ["tts", "conflicts"] });
    },
  });
}

export function useDeleteTtsTemplate() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: (id: string) => ttsService.deleteTemplate(id),
    onSuccess: () => {
      // The template's blocks leave every queue with it, and ad breaks lose their speech.
      queryClient.invalidateQueries({ queryKey: ["station-queue"] });
      queryClient.invalidateQueries({ queryKey: ["campaigns"] });
      queryClient.invalidateQueries({ queryKey: ["tts", "templates"] });
      queryClient.invalidateQueries({ queryKey: ["tts", "template-options"] });
    },
  });
}

export function useTtsPreview() {
  return useMutation({
    mutationFn: (data: TtsPreviewRequest) => ttsService.preview(data),
  });
}

/**
 * What is wrong with a template, found while it is being typed. The previous
 * answer stays until the next one arrives, so the message does not flicker.
 */
export function useTtsTemplateError(request: TtsPreviewRequest | null) {
  return useQuery({
    queryKey: ["tts", "template-error", request],
    queryFn: request ? async () => (await ttsService.preview(request)).error : skipToken,
    placeholderData: keepPreviousData,
    staleTime: Number.POSITIVE_INFINITY,
    gcTime: 0,
    retry: false,
  });
}

/** Syntax problems of a script; `null` skips the check. */
export function usePythonCheck(code: string | null) {
  return useQuery({
    queryKey: ["tts", "python-check", code],
    queryFn: code === null ? skipToken : () => ttsService.assistPython({ action: "check", code, line: 1, column: 1 }),
    placeholderData: keepPreviousData,
    gcTime: 0,
    retry: false,
  });
}

export function usePythonStatus() {
  return useQuery({
    queryKey: ["tts", "python"],
    queryFn: () => ttsService.python(),
    refetchInterval: (query) => (query.state.data?.state === "installing" ? PYTHON_POLL_MS : false),
  });
}

export function useSetupPython() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: () => ttsService.setupPython(),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["tts", "python"] });
    },
  });
}

export function useInstallPackage() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: (requirement: string) => ttsService.installPackage(requirement),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["tts", "python"] });
    },
  });
}

export function useRemovePackage() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: (name: string) => ttsService.removePackage(name),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["tts", "python"] });
    },
  });
}

export function useTtsRules(stationId: string) {
  return useQuery({
    queryKey: ["tts", "rules", stationId],
    queryFn: () => ttsService.rules(stationId),
    enabled: !!stationId,
  });
}

/** Creates a rule, or updates the one with the given `id`. */
export function useSaveTtsRule(stationId: string) {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: ({ id, data }: { id?: string; data: SaveTtsRule }) =>
      id ? ttsService.updateRule(stationId, id, data) : ttsService.createRule(stationId, data),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["tts", "rules", stationId] });
      queryClient.invalidateQueries({ queryKey: ["station-queue", stationId] });
    },
  });
}

export function useDeleteTtsRule(stationId: string) {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: (id: string) => ttsService.deleteRule(stationId, id),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["tts", "rules", stationId] });
      queryClient.invalidateQueries({ queryKey: ["station-queue", stationId] });
    },
  });
}

export function useTtsTemplateOptions(stationId: string) {
  return useQuery({
    queryKey: ["tts", "template-options", stationId],
    queryFn: () => ttsService.templateOptions(stationId),
    enabled: !!stationId,
  });
}

/** Checks whether a rule can be generated in advance; `null` skips the check. */
export function useTtsConflicts(request: TtsConflictRequest | null) {
  return useQuery({
    queryKey: ["tts", "conflicts", request],
    queryFn: request ? () => ttsService.conflicts(request) : skipToken,
  });
}

export function useInsertTtsBlock(stationId: string) {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: (data: InsertTtsRequest) => ttsService.insertBlock(stationId, data),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["station-queue", stationId] });
    },
  });
}

export function useRegenerateTtsBlock(stationId: string) {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: (itemId: string) => ttsService.regenerateBlock(stationId, itemId),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["station-queue", stationId] });
    },
  });
}
