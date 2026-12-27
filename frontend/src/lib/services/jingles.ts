import { api, httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type {
  Jingle,
  JingleRule,
  JingleSet,
  JingleUploadResult,
  QueueJingleRequest,
  SaveJingleRule,
  SaveJingleSet,
  UpdateJingle,
} from "@/types/jingles";

export interface AudioUpload {
  file: File;
  /** From 0 to 1. */
  onProgress: (fraction: number) => void;
  signal: AbortSignal;
}

export interface JingleUpload extends AudioUpload {
  setId: string;
}

const base = (stationId: string) => `/stations/${stationId}/jingles`;

export function createJinglesService(client: HttpClient) {
  return {
    sets: (stationId: string) => client.get<JingleSet[]>(`${base(stationId)}/sets`),
    createSet: (stationId: string, data: SaveJingleSet) => client.post<JingleSet>(`${base(stationId)}/sets`, data),
    updateSet: (stationId: string, setId: string, data: SaveJingleSet) =>
      client.put<JingleSet>(`${base(stationId)}/sets/${setId}`, data),
    deleteSet: (stationId: string, setId: string) => client.delete(`${base(stationId)}/sets/${setId}`),
    /** `jingleIds` lists every jingle of the set. */
    orderSet: (stationId: string, setId: string, jingleIds: string[]) =>
      client.put<JingleSet>(`${base(stationId)}/sets/${setId}/order`, { jingle_ids: jingleIds }),
    upload: (stationId: string, { setId, file, onProgress, signal }: JingleUpload) => {
      const data = new FormData();
      data.append("file", file);
      return api
        .post<JingleUploadResult>(`${base(stationId)}/sets/${setId}/jingles`, data, {
          headers: { "Content-Type": "multipart/form-data" },
          signal,
          onUploadProgress: ({ progress }) => onProgress(progress ?? 0),
        })
        .then((response) => response.data);
    },
    updateJingle: (stationId: string, jingleId: string, data: UpdateJingle) =>
      client.put<Jingle>(`${base(stationId)}/items/${jingleId}`, data),
    deleteJingle: (stationId: string, jingleId: string) => client.delete(`${base(stationId)}/items/${jingleId}`),
    rules: (stationId: string) => client.get<JingleRule[]>(`${base(stationId)}/rules`),
    createRule: (stationId: string, data: SaveJingleRule) => client.post<JingleRule>(`${base(stationId)}/rules`, data),
    updateRule: (stationId: string, ruleId: string, data: SaveJingleRule) =>
      client.put<JingleRule>(`${base(stationId)}/rules/${ruleId}`, data),
    deleteRule: (stationId: string, ruleId: string) => client.delete(`${base(stationId)}/rules/${ruleId}`),
    queue: (stationId: string, data: QueueJingleRequest) =>
      client.post<{ id: string }>(`${base(stationId)}/queue`, data),
    play: (stationId: string, jingleId: string) =>
      client.post<void>(`${base(stationId)}/play`, { jingle_id: jingleId }),
    stop: (stationId: string) => client.post<void>(`${base(stationId)}/stop`),
  };
}

export const jinglesService = createJinglesService(httpClient);

/** Address of a jingle for `<audio>`, which cannot send headers. */
export function jingleUrl(stationId: string, jingleId: string, token: string | null) {
  return `/api${base(stationId)}/items/${jingleId}/file?${new URLSearchParams({ token: token ?? "" })}`;
}
