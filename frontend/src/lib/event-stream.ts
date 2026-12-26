import { api } from "@/lib/api";

export interface ServerEvent {
  name: string;
  data: string;
}

/** Splits received text into events and keeps an unfinished one for the next call. */
export function createEventParser() {
  let rest = "";
  return (text: string): ServerEvent[] => {
    const blocks = (rest + text).split("\n\n");
    rest = blocks.pop() ?? "";
    return blocks.flatMap((block) => {
      const lines = block.split("\n");
      const values = (name: string) =>
        lines.filter((line) => line.startsWith(`${name}:`)).map((line) => line.slice(name.length + 1).trimStart());
      const data = values("data");
      // Comments keep the connection open.
      return data.length > 0 ? [{ name: values("event")[0] ?? "message", data: data.join("\n") }] : [];
    });
  };
}

/**
 * Reads server-sent events until the server ends the stream. Unlike `EventSource` it sends the session in a header,
 * which does not end up in the logs of proxies. All events that arrive together are passed on together.
 */
export async function readEvents(
  url: string,
  { signal, onOpen, onEvents }: { signal: AbortSignal; onOpen: () => void; onEvents: (events: ServerEvent[]) => void },
) {
  const { data } = await api.get<ReadableStream<Uint8Array>>(url, {
    adapter: "fetch",
    // Outside of a browser `fetch` knows no relative addresses.
    baseURL: new URL("/api", window.location.origin).href,
    responseType: "stream",
    headers: { Accept: "text/event-stream" },
    signal,
  });
  onOpen();
  const reader = data.getReader();
  const decoder = new TextDecoder();
  const parse = createEventParser();
  for (;;) {
    const { done, value } = await reader.read();
    if (done || signal.aborted) return;
    const events = parse(decoder.decode(value, { stream: true }));
    if (events.length > 0) onEvents(events);
  }
}
