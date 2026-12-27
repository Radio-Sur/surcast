export function formatDateTime(value: string, language: string) {
  return new Date(value).toLocaleString(language, { dateStyle: "medium", timeStyle: "short" });
}

/** The local date as `YYYY-MM-DD`. */
export function formatDate(date: Date): string {
  const year = date.getFullYear();
  const month = (date.getMonth() + 1).toString().padStart(2, "0");
  const day = date.getDate().toString().padStart(2, "0");
  return `${year}-${month}-${day}`;
}

/** Shows a `YYYY-MM-DD` date. */
export function displayDate(
  date: string,
  language: string,
  options: Intl.DateTimeFormatOptions = { dateStyle: "medium" },
) {
  return new Date(`${date}T00:00:00`).toLocaleDateString(language, options);
}
