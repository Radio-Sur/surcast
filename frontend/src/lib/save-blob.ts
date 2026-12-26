/** Offers `blob` to the user as a file download. */
export function saveBlob(blob: Blob, fileName: string) {
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = fileName;
  link.click();
  // Some browsers start reading the URL only after the click handler is done.
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}
