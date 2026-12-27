import axios from "axios";
import type { AuthResponse } from "@/types";
import type { HttpClient } from "./http-client";
import { localTokenStorage } from "./token-storage";

const api = axios.create({
  baseURL: "/api",
  headers: { "Content-Type": "application/json" },
});

api.interceptors.request.use((config) => {
  const token = localTokenStorage.getAccessToken();
  if (token) config.headers.Authorization = `Bearer ${token}`;
  return config;
});

/** Whether the server refused to renew the session, rather than being out of reach for a moment. */
function isRefusal(error: unknown) {
  return axios.isAxiosError(error) && [400, 401, 403].includes(error.response?.status ?? 0);
}

async function requestTokens(): Promise<string> {
  const refreshToken = localTokenStorage.getRefreshToken();
  if (!refreshToken) {
    localTokenStorage.clear();
    throw new Error("There is no session to renew");
  }
  try {
    const { data } = await axios.post<AuthResponse>("/api/auth/refresh", { refresh_token: refreshToken });
    // Tabs that renew together get the same refresh token.
    const stored = localTokenStorage.getRefreshToken();
    if (stored !== refreshToken && stored !== data.refresh_token) throw new Error("Session changed during refresh");
    localTokenStorage.setRefreshToken(data.refresh_token);
    localTokenStorage.setAccessToken(data.access_token);
    return data.access_token;
  } catch (error) {
    console.warn("Token refresh failed");
    if (isRefusal(error) && localTokenStorage.getRefreshToken() === refreshToken) localTokenStorage.clear();
    throw error;
  }
}

let renewal: Promise<string> | null = null;

/**
 * Resolves to an access token that can take the place of `expired`. Everyone who asks at the same time shares one
 * request. Signs out when the server refuses; after any other failure it can be tried again.
 */
export function renewAccessToken(expired: string | null): Promise<string> {
  const current = localTokenStorage.getAccessToken();
  // Another tab was faster, or this is a late answer to a request from before the last renewal.
  if (current && current !== expired) return Promise.resolve(current);
  renewal ??= requestTokens().finally(() => {
    renewal = null;
  });
  return renewal;
}

api.interceptors.response.use(
  (response) => response,
  async (error) => {
    const request = error.config;
    if (
      error.response?.status !== 401 ||
      !request ||
      request._retry ||
      ["/auth/login", "/auth/login/two-factor", "/auth/refresh"].includes(request.url)
    ) {
      return Promise.reject(error);
    }
    request._retry = true;
    const used = String(request.headers.Authorization ?? "").replace(/^Bearer /, "");
    try {
      request.headers.Authorization = `Bearer ${await renewAccessToken(used || null)}`;
    } catch (reason) {
      // The session may be fine, so callers must not take this for the end of it.
      return Promise.reject(axios.isAxiosError(reason) && !isRefusal(reason) ? reason : error);
    }
    return api(request);
  },
);

export const httpClient: HttpClient = {
  get: <T>(url: string) => api.get<T>(url).then((r) => r.data),
  getBlob: (url: string) =>
    api
      .get<ArrayBuffer>(url, { responseType: "arraybuffer" })
      .then((r) => new Blob([r.data], { type: String(r.headers["content-type"] ?? "") })),
  post: <T>(url: string, data?: unknown) => api.post<T>(url, data).then((r) => r.data),
  put: <T>(url: string, data?: unknown) => api.put<T>(url, data).then((r) => r.data),
  patch: <T>(url: string, data?: unknown) => api.patch<T>(url, data).then((r) => r.data),
  delete: (url: string, data?: unknown) => api.delete(url, data ? { data } : undefined).then(() => undefined),
  postFormData: <T>(url: string, data: FormData) =>
    api.post<T>(url, data, { headers: { "Content-Type": "multipart/form-data" } }).then((r) => r.data),
  putFormData: <T>(url: string, data: FormData) =>
    api.put<T>(url, data, { headers: { "Content-Type": "multipart/form-data" } }).then((r) => r.data),
  sendFile: <T>(method: "post" | "put", url: string, file: File) =>
    api
      .request<T>({ method, url, data: file, headers: { "Content-Type": "application/octet-stream" } })
      .then((r) => r.data),
};

export { api };
