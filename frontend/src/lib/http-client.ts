export interface HttpClient {
  get<T>(url: string): Promise<T>;
  getBlob(url: string): Promise<Blob>;
  post<T>(url: string, data?: unknown): Promise<T>;
  put<T>(url: string, data?: unknown): Promise<T>;
  patch<T>(url: string, data?: unknown): Promise<T>;
  delete(url: string, data?: unknown): Promise<void>;
  postFormData<T>(url: string, data: FormData): Promise<T>;
  putFormData<T>(url: string, data: FormData): Promise<T>;
  /** Sends the file itself as the body. */
  sendFile<T>(method: "post" | "put", url: string, file: File): Promise<T>;
}

export interface TokenStorage {
  getAccessToken(): string | null;
  getRefreshToken(): string | null;
  setAccessToken(token: string): void;
  setRefreshToken(token: string): void;
  clear(): void;
}
