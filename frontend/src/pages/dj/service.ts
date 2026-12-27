import axios from "axios";
import type { DjCredentials, DjSession, DjStatus } from "@/types/dj";
import type { DeckSet } from "@/types/jingles";
import type { PaginatedBroadcasts } from "@/types/live";
import { djToken } from "./token";

/** Apart from the client of the panel, which would send and renew the panel's token. */
const api = axios.create({ baseURL: "/api/dj" });

api.interceptors.request.use((config) => {
  const token = djToken.get();
  if (token) config.headers.Authorization = `Bearer ${token}`;
  return config;
});

api.interceptors.response.use(
  (response) => response,
  (error) => {
    // A late answer to an old session must not end a new one.
    const isCurrent = error.config?.headers?.Authorization === `Bearer ${djToken.get()}`;
    if (error.response?.status === 401 && isCurrent) djToken.expire();
    return Promise.reject(error);
  },
);

export const djService = {
  login: (credentials: DjCredentials) => api.post<DjSession>("/login", credentials).then((r) => r.data),
  /** Ends the session on the server. Nobody waits for it: the page forgets the token in any case. */
  logout: (token: string) => {
    fetch("/api/dj/logout", {
      method: "POST",
      headers: { Authorization: `Bearer ${token}` },
      keepalive: true,
    }).catch(() => {});
  },
  status: () => api.get<DjStatus>("/me").then((r) => r.data),
  recordings: (page: number, perPage: number) =>
    api.get<PaginatedBroadcasts>("/recordings", { params: { page, per_page: perPage } }).then((r) => r.data),
  jingles: () => api.get<DeckSet[]>("/jingles").then((r) => r.data),
  playJingle: (jingleId: string) => api.post("/jingles/play", { jingle_id: jingleId }).then(() => undefined),
  stopJingle: () => api.post("/jingles/stop").then(() => undefined),
};

/** Address of a recording for `<audio>` and links, which cannot send headers. */
export function djRecordingUrl(broadcastId: string, token: string, download = false) {
  const query = new URLSearchParams({ token });
  if (download) query.set("download", "1");
  return `/api/dj/recordings/${broadcastId}/file?${query}`;
}
