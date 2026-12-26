export function formatDateTime(value: string, language: string) {
  return new Date(value).toLocaleString(language, { dateStyle: "medium", timeStyle: "short" });
}
