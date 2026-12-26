import { describe, expect, it, vi } from "vitest";
import { toPlainMarkdown, toPythonSuggestions, toSignatureHelp } from "@/components/code-editor/python-language";
import { sharedRegistration } from "@/components/code-editor/shared-registration";

const KINDS = { Module: 8, Class: 5, Function: 1, Property: 9, Variable: 4, Keyword: 17, Field: 3 } as const;

describe("toPythonSuggestions", () => {
  it("replaces what was typed and keeps the order of the server", () => {
    const item = { kind: "function", detail: "", documentation: "" } as const;
    const [get, options] = toPythonSuggestions(
      [
        { ...item, label: "zget", insert_text: "zget", replace_length: 2 },
        { ...item, label: "options", insert_text: "options", replace_length: 0 },
      ],
      { lineNumber: 3, column: 14 },
      KINDS as never,
    );
    expect(get.kind).toBe(KINDS.Function);
    expect(get.range).toEqual({ startLineNumber: 3, startColumn: 12, endLineNumber: 3, endColumn: 14 });
    expect(options.range).toMatchObject({ startColumn: 14, endColumn: 14 });
    expect((get.sortText ?? "") < (options.sortText ?? "")).toBe(true);
  });

  it("matches a dictionary key together with its quote", () => {
    const [key] = toPythonSuggestions(
      [{ label: "title", kind: "key", detail: "", documentation: "", insert_text: '"title"', replace_length: 3 }],
      { lineNumber: 1, column: 20 },
      KINDS as never,
    );
    expect(key).toMatchObject({ label: "title", kind: KINDS.Field, insertText: '"title"', filterText: '"title"' });
  });
});

it("points signature help at the active parameter", () => {
  const help = toSignatureHelp(
    [{ label: "get(url, **kwargs)", documentation: "", parameters: ["url", "**kwargs"] }],
    1,
  );
  expect(help.activeParameter).toBe(1);
  expect(help.signatures[0].parameters.map((parameter) => parameter.label)).toEqual(["url", "**kwargs"]);
});

it("keeps documentation with backticks in one plain block", () => {
  expect(toPlainMarkdown("Use ```x``` here")).toBe("````text\nUse ```x``` here\n````");
});

describe("sharedRegistration", () => {
  it("registers once for all editors and again after the last one closed", () => {
    const dispose = vi.fn();
    const register = vi.fn(() => [{ dispose }]);
    const acquire = sharedRegistration(register);
    const releaseFirst = acquire();
    const releaseSecond = acquire();
    expect(register).toHaveBeenCalledTimes(1);
    releaseFirst();
    expect(dispose).not.toHaveBeenCalled();
    releaseSecond();
    expect(dispose).toHaveBeenCalledTimes(1);
    acquire();
    expect(register).toHaveBeenCalledTimes(2);
  });
});
