/**
 * What can be typed at a place of a Handlebars template. Mirrors the scope
 * rules of `backend/src/tts/template.rs`, which has the final say.
 */
import { TAG_GROUPS, type TagList, type TtsKey } from "@/lib/tts-template-tags";
import type { CodeProblem } from "@/types/tts";

interface Value {
  shape: "object" | "text" | TagList;
  description?: TtsKey;
  live: boolean;
  sample?: string;
  fields?: Map<string, Value>;
  /** Element of a list. */
  item?: Value;
}

interface Scope {
  /** `null` when the block reads something unknown. */
  value: Value | null;
  params: Map<string, Value>;
  /** The kind of list that the innermost loop here goes through. */
  looped: TagList | null;
}

interface Block {
  name: string;
  /** Only `each` and `with` change what a name means. */
  scope: Scope | null;
  /** Past `{{else}}`, where the scope no longer applies. */
  inverse: boolean;
}

export interface HandlebarsSuggestion {
  label: string;
  kind: "field" | "object" | "helper" | "block" | "keyword";
  description?: TtsKey;
  live: boolean;
  insertText: string;
  isSnippet: boolean;
  /** Characters before the cursor that `insertText` replaces. */
  replaceLength: number;
  /** The text is unfinished: ask for suggestions again. */
  retrigger: boolean;
}

export interface HandlebarsHover {
  start: number;
  end: number;
  label: string;
  description: TtsKey;
  live: boolean;
  sample?: string;
}

const HELPERS = new Map<string, { description: TtsKey; maxArgs: number; block?: boolean; head?: boolean }>([
  ["if", { description: "block_if", maxArgs: 1, block: true }],
  ["unless", { description: "block_unless", maxArgs: 1, block: true }],
  ["each", { description: "block_each", maxArgs: 1, block: true }],
  ["with", { description: "block_with", maxArgs: 1, block: true }],
  ["upper", { description: "helper_upper", maxArgs: 1, head: true }],
  ["lower", { description: "helper_lower", maxArgs: 1, head: true }],
  ["len", { description: "helper_len", maxArgs: 1, head: true }],
  ["join", { description: "helper_join", maxArgs: 3, head: true }],
  ["eq", { description: "helper_eq", maxArgs: 2 }],
  ["ne", { description: "helper_ne", maxArgs: 2 }],
  ["gt", { description: "helper_gt", maxArgs: 2 }],
  ["gte", { description: "helper_gte", maxArgs: 2 }],
  ["lt", { description: "helper_lt", maxArgs: 2 }],
  ["lte", { description: "helper_lte", maxArgs: 2 }],
  ["and", { description: "helper_and", maxArgs: Number.POSITIVE_INFINITY }],
  ["or", { description: "helper_or", maxArgs: Number.POSITIVE_INFINITY }],
  ["not", { description: "helper_not", maxArgs: 1 }],
]);

const LOOP_LOCALS = new Map<string, Value>([
  ["@index", { shape: "text", description: "tag_loop_index", live: false }],
  ["@first", { shape: "text", description: "tag_loop_first", live: false }],
  ["@last", { shape: "text", description: "tag_loop_last", live: false }],
]);

function buildRoot(): Value {
  const root = new Map<string, Value>();
  const songLists: Value[] = [];
  for (const group of TAG_GROUPS) {
    if (group.handlebarsOnly) continue;
    for (const { path, description, live = false, list, sample } of group.tags) {
      const value: Value = { shape: list ?? "text", description, live, sample };
      if (list === "songs") songLists.push(value);
      if (list === "names") value.item = { shape: "text", description: "tag_listed_artist", live };
      const [name, field] = path.split(".");
      if (!field) {
        root.set(name, value);
        continue;
      }
      let parent = root.get(name);
      if (!parent) {
        parent = { shape: "object", description: group.title, live: false, fields: new Map() };
        root.set(name, parent);
      }
      parent.fields?.set(field, value);
    }
  }
  const songFields = root.get("next")?.fields ?? [];
  for (const list of songLists) {
    const { live } = list;
    const fields = new Map(
      Array.from(songFields, ([name, field]): [string, Value] => {
        const item = field.item && { ...field.item, live };
        return [name, { ...field, live, item }];
      }),
    );
    list.item = { shape: "object", description: "tag_listed_song", live, fields };
  }
  return { shape: "object", live: false, fields: root };
}

const ROOT_SCOPE: Scope = { value: buildRoot(), params: new Map(), looped: null };

function scopesOf(blocks: Block[]): Scope[] {
  return [ROOT_SCOPE, ...blocks.flatMap((block) => (block.scope && !block.inverse ? [block.scope] : []))];
}

function resolve(path: string, scopes: Scope[]): Value | null {
  let depth = scopes.length - 1;
  let rest = path;
  if (/^@root(?![\w])/.test(rest)) {
    depth = 0;
    rest = rest.slice("@root".length);
  } else if (rest.startsWith("@")) {
    return (scopes[depth].looped && LOOP_LOCALS.get(rest)) || null;
  }
  for (; rest === ".." || rest.startsWith("../"); rest = rest.slice(3)) depth--;
  if (depth < 0) return null;

  const names = rest.split(/[./]/).filter((name) => name !== "" && name !== "this");
  let value: Value | null | undefined = scopes[depth].value;
  // Block parameters stay visible in nested blocks.
  let param: Value | undefined;
  if (path === rest) for (const scope of scopes) param = scope.params.get(names[0]) ?? param;
  if (param) {
    value = param;
    names.shift();
  }
  for (const name of names) value = /^\[?\d+\]?$/.test(name) ? value?.item : value?.fields?.get(name);
  return value ?? null;
}

function openBlock(blocks: Block[], tag: string) {
  const match = /^#\s*(\w+)\s*(.*?)(?:\s+as\s+\|([^|]*)\|)?$/s.exec(tag);
  if (!match) return;
  const [, name, subject, names = ""] = match;
  let scope: Scope | null = null;
  if (name === "each" || name === "with") {
    const scopes = scopesOf(blocks);
    const target = resolve(subject, scopes);
    const value = (name === "each" ? target?.item : target) ?? null;
    const [first, second] = names.split(/\s+/).filter(Boolean);
    const params = new Map<string, Value>();
    if (first && value) params.set(first, value);
    if (second) params.set(second, { shape: "text", description: "tag_loop_index", live: false });
    const looped = target?.shape === "names" ? "names" : "songs";
    scope = { value, params, looped: name === "each" ? looped : scopes[scopes.length - 1].looped };
  }
  blocks.push({ name, scope, inverse: false });
}

/** Blocks still open at the end of `before`, and the unfinished tag there. */
function scan(before: string): { blocks: Block[]; tag: string | null } {
  const blocks: Block[] = [];
  let from = 0;
  for (;;) {
    const start = before.indexOf("{{", from);
    if (start < 0) return { blocks, tag: null };
    const comment = /^\{\{~?!(--)?/.exec(before.slice(start, start + 6));
    const end = before.indexOf(comment?.[1] ? "--}}" : "}}", start + 2);
    if (end < 0) return { blocks, tag: comment ? null : before.slice(start + 2) };
    from = before.indexOf("}}", end) + 2;
    if (comment) continue;

    const tag = before.slice(start + 2, end).replace(/^[{~\s]+|[~\s]+$/g, "");
    if (tag.startsWith("#")) {
      openBlock(blocks, tag);
    } else if (tag.startsWith("/")) {
      const opened = blocks.map((block) => block.name).lastIndexOf(tag.slice(1).trim());
      if (opened >= 0) blocks.length = opened;
    } else if (/^(else\b|\^)/.test(tag) && blocks.length > 0) {
      blocks[blocks.length - 1].inverse = true;
    }
  }
}

/** The innermost unfinished call; `null` inside a string or `|names|`. */
function parseCall(expression: string): { finished: string[]; partial: string; nested: boolean } | null {
  const calls: string[][] = [[]];
  let partial = "";
  const finish = () => {
    if (partial) calls[calls.length - 1].push(partial);
    partial = "";
  };
  for (let i = 0; i < expression.length; i++) {
    const char = expression[i];
    if (char === '"' || char === "'") {
      const end = expression.indexOf(char, i + 1);
      if (end < 0) return null;
      partial += expression.slice(i, end + 1);
      i = end;
    } else if (char === "(") {
      finish();
      calls.push([]);
    } else if (char === ")") {
      if (calls.length > 1) calls.pop();
      partial = "()";
    } else if (char === "|") {
      return null;
    } else if (/\s/.test(char)) {
      finish();
    } else {
      partial += char;
    }
  }
  return { finished: calls[calls.length - 1], partial, nested: calls.length > 1 };
}

/** Braces a finished tag still needs, given the text after the cursor. */
function missingBraces(after: string, braces: number): { missing: string; adjacent: boolean } {
  const present = /^\s*~?(\}*)/.exec(after)?.[1].length ?? 0;
  if (present > 0) return { missing: "}".repeat(Math.max(0, braces - present)), adjacent: true };
  const close = after.indexOf("}}");
  const open = after.indexOf("{{");
  if (close >= 0 && (open < 0 || close < open)) return { missing: "", adjacent: false };
  return { missing: "}".repeat(braces), adjacent: true };
}

/** A list stands for the kinds of lists that suit. */
type Expected = "text" | "object" | "any" | TagList[];

function fits(value: Value, expected: Expected): boolean {
  if (expected === "any") return true;
  if (expected === "text") return value.shape !== "songs";
  if (expected === "object") return value.shape === "object";
  const suits = ({ shape }: Value) => (shape === "songs" || shape === "names") && expected.includes(shape);
  return suits(value) || Array.from(value.fields?.values() ?? []).some(suits);
}

/** Loops over songs cannot be nested; one over artists fits into them. */
function loopableLists(scopes: Scope[]): TagList[] {
  if (scopes.some(({ looped }) => looped === "names")) return [];
  return scopes.some(({ looped }) => looped) ? ["names"] : ["songs", "names"];
}

export function completeHandlebars(before: string, after: string): HandlebarsSuggestion[] {
  const { blocks, tag } = scan(before);
  if (tag === null) return [];
  const scopes = scopesOf(blocks);
  const scope = scopes[scopes.length - 1];
  const loopable = loopableLists(scopes);
  const toRoot = "../".repeat(scopes.length - 1);
  const isTriple = tag.startsWith("{");
  const body = tag.replace(/^\{?~?\s*/, "");
  const { missing, adjacent } = missingBraces(after, isTriple ? 3 : 2);
  const openBlockName = blocks[blocks.length - 1]?.name;

  const suggestions: HandlebarsSuggestion[] = [];
  const add = (
    suggestion: Pick<HandlebarsSuggestion, "label" | "kind" | "description" | "insertText" | "replaceLength"> &
      Partial<HandlebarsSuggestion>,
  ) => suggestions.push({ live: false, isSnippet: false, retrigger: false, ...suggestion });

  const addBlocks = (replaceLength: number) => {
    const block = (name: string, subject: string | null, description: TtsKey, live = false) => {
      const argument = subject ?? `\${1:${toRoot}next}`;
      const label = subject ? `#${name} ${subject}` : `#${name}`;
      // With other text before the closing braces only the opening is safe.
      const insertText = adjacent ? `#${name} ${argument}}}$0{{/${name}${missing}` : `#${name} ${subject ?? ""}`;
      add({ label, kind: "block", description, live, insertText, isSnippet: adjacent, replaceLength });
    };
    block("if", null, "block_if");
    block("unless", null, "block_unless");
    if (loopable.includes("songs")) {
      block("each", `${toRoot}upcoming`, "block_each", true);
      block("each", `${toRoot}playlist.songs`, "block_each");
    }
    if (loopable.includes("names")) {
      const artists = scope.value?.fields?.get("artists");
      block("each", artists ? "artists" : `${toRoot}next.artists`, "block_each_artist", artists?.live);
    }
    block("with", `${toRoot}next`, "block_with");
    block("with", `${toRoot}prev`, "block_with");
  };

  const addClosing = (replaceLength: number) => {
    if (!openBlockName) return;
    const label = `/${openBlockName}`;
    add({ label, kind: "block", description: "block_close", insertText: label + missing, replaceLength });
  };

  const addHelpers = (replaceLength: number, isHead: boolean) => {
    for (const [name, helper] of HELPERS) {
      if (helper.block || (isHead && !helper.head)) continue;
      const { description } = helper;
      add({ label: name, kind: "helper", description, insertText: `${name} `, replaceLength, retrigger: true });
    }
  };

  const addValues = (partial: string, expected: Expected, ending: string) => {
    const wordStart = Math.max(partial.lastIndexOf("."), partial.lastIndexOf("/")) + 1;
    const base = partial.slice(0, wordStart);
    // `.` and `..` are still being typed.
    if (/(^|\/)\.\.?$/.test(base)) return;
    const replaceLength = partial.length - wordStart;
    if (Array.isArray(expected) && expected.length === 0) return;

    const addValue = (name: string, value: Value) => {
      if (!fits(value, expected)) return;
      // A list of names has no text of its own, but its entries do.
      const descend =
        (value.shape === "object" && (expected === "text" || Array.isArray(expected))) ||
        (value.shape === "names" && expected === "text");
      add({
        label: name,
        kind: value.shape === "object" ? "object" : "field",
        description: value.description,
        live: value.live,
        insertText: descend ? `${name}.` : name + ending,
        replaceLength,
        retrigger: descend,
      });
    };

    if (base === "") {
      for (const { params } of scopes) for (const [name, value] of params) addValue(name, value);
    }
    if (base === "" && scope.value?.shape === "text") addValue("this", scope.value);
    const target = base === "" ? scope.value : resolve(base, scopes);
    for (const [name, value] of target?.fields ?? []) addValue(name, value);
    if (base !== "" && target?.shape === "names" && target.item) addValue("[0]", target.item);
    if (base === "" && scope.looped && expected !== "object") {
      for (const [name, value] of LOOP_LOCALS) addValue(name, value);
    }
    if (/^(\.\.\/)*$/.test(base) && base.length < toRoot.length) {
      add({
        label: "../",
        kind: "object",
        description: "tag_outer",
        insertText: "../",
        replaceLength,
        retrigger: true,
      });
    }
  };

  if (/^\/\w*$/.test(body)) {
    addClosing(body.length);
    return suggestions;
  }
  if (/^#\w*$/.test(body)) {
    if (!isTriple) addBlocks(body.length);
    return suggestions;
  }

  const isBlock = body.startsWith("#");
  const call = parseCall(isBlock ? body.slice(1) : body);
  if (!call || !/^[\w@./[\]]*$/.test(call.partial)) return suggestions;
  const { partial, nested } = call;
  const isElse = !nested && !isBlock && call.finished[0] === "else";
  const [name, ...args] = isElse ? call.finished.slice(1) : call.finished;

  if (name === undefined) {
    if (isElse) {
      add({
        label: "if",
        kind: "keyword",
        description: "block_else_if",
        insertText: "if ",
        replaceLength: partial.length,
        retrigger: true,
      });
    } else if (nested) {
      addHelpers(partial.length, false);
    } else if (!isBlock) {
      addValues(partial, "text", missing);
      if (/[./]/.test(partial)) return suggestions;
      addHelpers(partial.length, true);
      if (isTriple) return suggestions;
      if (openBlockName && !blocks[blocks.length - 1].inverse) {
        const replaceLength = partial.length;
        add({ label: "else", kind: "keyword", description: "block_else", insertText: `else${missing}`, replaceLength });
        add({
          label: "else if",
          kind: "keyword",
          description: "block_else_if",
          insertText: "else if ",
          replaceLength,
          retrigger: true,
        });
      }
      addClosing(partial.length);
      addBlocks(partial.length);
    }
    return suggestions;
  }

  const helper = HELPERS.get(name);
  if (!helper) return suggestions;
  if (name === "join" && args.length > 0) {
    const isFirst = args.length === 1;
    if (partial === "" && args.length < helper.maxArgs) {
      const label = isFirst ? '", "' : '" & "';
      const description = isFirst ? "join_separator" : "join_last_separator";
      add({ label, kind: "keyword", description, insertText: label, replaceLength: 0 });
    }
    return suggestions;
  }
  if (args.length >= helper.maxArgs) {
    if (isBlock && !nested && args.length === 1 && (name === "each" || name === "with")) {
      const variable = resolve(args[0], scopes)?.shape === "names" ? "name" : "song";
      add({
        label: `as |${variable}|`,
        kind: "keyword",
        description: "block_as",
        insertText: `as |\${1:${variable}}|`,
        isSnippet: true,
        replaceLength: partial.length,
      });
    }
    return suggestions;
  }
  const expectations: Partial<Record<string, Expected>> = {
    each: loopable,
    with: "object",
    upper: "text",
    lower: "text",
    join: ["names"],
  };
  addValues(partial, expectations[name] ?? "any", "");
  if (name === "each" && toRoot && partial === "") {
    const songLists = loopable.includes("songs") ? ["upcoming", "playlist.songs"] : [];
    for (const path of [...songLists, ...(loopable.includes("names") ? ["next.artists"] : [])]) {
      const value = resolve(path, [ROOT_SCOPE]);
      const label = toRoot + path;
      add({
        label,
        kind: "field",
        description: value?.description,
        live: value?.live,
        insertText: label,
        replaceLength: 0,
      });
    }
  }
  return suggestions;
}

/** `tag` as it has to be inserted: its braces may be there already. */
export function fitTag(tag: string, before: string, after: string): string {
  const expression = /^\{\{([^{}]*)\}\}$/.exec(tag)?.[1];
  if (expression === undefined || scan(before).tag === null) return tag;
  return expression + missingBraces(after, 2).missing;
}

export function hoverHandlebars(text: string, offset: number): HandlebarsHover | null {
  const left = /[\w@./[\]]*$/.exec(text.slice(0, offset))?.[0] ?? "";
  // Up to the end of the segment: `next` in `next.title` is the song.
  const right = /^[\w@[\]]*/.exec(text.slice(offset))?.[0] ?? "";
  const { blocks, tag } = scan(text.slice(0, offset - left.length));
  const isClosing = left.startsWith("/");
  const token = (isClosing ? left.slice(1) : left) + right;
  if (tag === null || token === "") return null;

  const call = parseCall(tag.replace(/^\{?~?\s*#?/, ""));
  if (!call) return null;
  const end = offset + right.length;
  const start = end - token.length;
  const helper = call.finished.length === 0 || call.finished[0] === "else" ? HELPERS.get(token) : undefined;
  if (helper) return { start, end, label: token, description: helper.description, live: false };
  const value = isClosing ? null : resolve(token, scopesOf(blocks));
  if (!value?.description) return null;
  return { start, end, label: token, description: value.description, live: value.live, sample: value.sample };
}

/** Marks the tag an error message such as `line 2, column 5: ...` points to. */
export function templateProblem(error: string, content: string): CodeProblem {
  const match = /^line (\d+), column (\d+): /.exec(error);
  const line = Number(match?.[1] ?? 1);
  const column = Number(match?.[2] ?? 1);
  const text = content.split("\n")[line - 1] ?? "";
  const close = text.indexOf("}}", column - 1);
  return {
    line,
    column,
    end_line: line,
    end_column: Math.max(column + 1, close < 0 ? text.length + 1 : close + 3),
    message: match ? error.slice(match[0].length) : error,
  };
}
