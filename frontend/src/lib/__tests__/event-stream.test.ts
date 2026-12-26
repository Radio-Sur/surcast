import { describe, expect, it } from "vitest";
import { createEventParser } from "@/lib/event-stream";

describe("createEventParser", () => {
  it("puts events together that arrive in pieces and ignores comments", () => {
    const parse = createEventParser();
    expect(parse("event: entry\nda")).toEqual([]);
    expect(parse('ta: {"id":1}\n')).toEqual([]);
    expect(parse("\n:\n\ndata: a\ndata: b\n\nevent: missed\ndata:7\n\nevent: en")).toEqual([
      { name: "entry", data: '{"id":1}' },
      { name: "message", data: "a\nb" },
      { name: "missed", data: "7" },
    ]);
  });
});
