import { StringStream } from "@codemirror/streamparser";
import type { StreamParser } from "@codemirror/streamparser";
import { shell } from "@codemirror/legacy-modes/mode/shell";
import { toml } from "@codemirror/legacy-modes/mode/toml";
import { yaml } from "@codemirror/legacy-modes/mode/yaml";
import { NodeSet, NodeType, Tree } from "@lezer/common";
import type { Parser } from "@lezer/common";
import { parser as cssParser } from "@lezer/css";
import { styleTags, tagHighlighter, tags as t } from "@lezer/highlight";
import type { Tag } from "@lezer/highlight";
import { configureNesting, parser as htmlParser } from "@lezer/html";
import { parser as jsParser } from "@lezer/javascript";
import { parser as jsonParser } from "@lezer/json";
import { parser as xmlParser } from "@lezer/xml";

// Highlighting a static block needs only the grammars, which carry their own
// highlighting. The CodeMirror language packages wrap the same grammars but
// bring the editor with them (@codemirror/view and its kin), so the docs and
// every page with a code block would load an editor nobody types in. The
// editor's own languages are in languages.ts; the test in
// test/syntax.test.ts holds this module to the editor's highlighting.

export type CodeLanguage =
  | "typescript"
  | "javascript"
  | "json"
  | "html"
  | "xml"
  | "toml"
  | "shell"
  | "yaml"
  | "gherkin"
  | "feature"
  | "text";

/** The YAML mode names a key an atom and its colon meta, which would draw keys as numbers and colons as comments. */
export const YAML_TOKENS: Record<string, Tag> = { atom: t.propertyName, meta: t.punctuation };

/** Token table for the Gherkin stream parser (uses standard legacy token names). */
export const GHERKIN_TOKENS: Record<string, Tag> = {};

export interface GherkinState {
  /** Active multiline docstring delimiter (`"""` or triple backticks), or null outside docstrings. */
  docstring: '"""' | "```" | null;
  /** Inside a quoted string on the current line. */
  inString: boolean;
  /** Inside a Gherkin data/examples table row (`| ... |`). */
  inTable: boolean;
  /** Current line started with a `@tag`, so space-separated tags continue to match. */
  onTagLine: boolean;
  /** True before the first non-whitespace token on the current line. */
  atLineStart: boolean;
}

const GHERKIN_SECTION =
  /^(?:Feature|Rule|Background|Scenario Outline|Scenario Template|Scenario|Examples|Scenarios)(?=\s*:)/;
const GHERKIN_STEP = /^(?:Given|When|Then|And|But|\*)(?=\s|$)/;
const GHERKIN_TEMPLATE_VAR = /^\{\{[A-Za-z_][A-Za-z0-9_]*\}\}/;
const GHERKIN_OUTLINE_PARAM = /^<[A-Za-z_][A-Za-z0-9_ -]*>/;
const GHERKIN_TAG = /^@[^\s@#]+/;
const GHERKIN_NUMBER = /^-?\d+(?:\.\d+)?(?=\b|\s|$|\|)/;

/**
 * Lightweight, zero-dependency Gherkin stream parser shared by static
 * highlighting (`syntaxTree`) and the CodeMirror 6 editor (`gherkinLanguage`).
 */
export const gherkinStreamParser: StreamParser<GherkinState> = {
  name: "gherkin",
  startState: (): GherkinState => ({
    docstring: null,
    inString: false,
    inTable: false,
    onTagLine: false,
    atLineStart: true,
  }),
  copyState: (state: GherkinState): GherkinState => ({ ...state }),
  blankLine: (state: GherkinState) => {
    state.inString = false;
    state.inTable = false;
    state.onTagLine = false;
    state.atLineStart = true;
  },
  token(stream, state): string | null {
    if (state.docstring) {
      if (stream.sol()) state.atLineStart = true;
      if (stream.eatSpace()) return null;
      if (state.atLineStart) {
        state.atLineStart = false;
        if (stream.match(state.docstring)) {
          state.docstring = null;
          return "string";
        }
      }
      if (stream.match(GHERKIN_TEMPLATE_VAR)) return "property";
      if (stream.match(GHERKIN_OUTLINE_PARAM)) return "type";
      stream.next();
      while (!stream.eol()) {
        if (stream.match(GHERKIN_TEMPLATE_VAR, false)) break;
        if (stream.match(GHERKIN_OUTLINE_PARAM, false)) break;
        stream.next();
      }
      return "string";
    }

    if (stream.sol()) {
      state.inString = false;
      state.inTable = false;
      state.onTagLine = false;
      state.atLineStart = true;
    }

    if (state.inString) {
      if (stream.peek() === '"') {
        stream.next();
        state.inString = false;
        return "string";
      }
      if (stream.match(GHERKIN_TEMPLATE_VAR)) return "property";
      if (stream.match(GHERKIN_OUTLINE_PARAM)) return "type";
      if (stream.peek() === "\\") {
        stream.next();
        stream.next();
        return "string";
      }
      stream.next();
      while (!stream.eol()) {
        const ch = stream.peek();
        if (ch === '"' || ch === "\\") break;
        if (stream.match(GHERKIN_TEMPLATE_VAR, false)) break;
        if (stream.match(GHERKIN_OUTLINE_PARAM, false)) break;
        stream.next();
      }
      return "string";
    }

    if (stream.eatSpace()) return null;

    if (state.atLineStart) {
      state.atLineStart = false;
      if (stream.peek() === "#") {
        stream.skipToEnd();
        return "comment";
      }
      if (stream.match('"""')) {
        state.docstring = '"""';
        return "string";
      }
      if (stream.match("```")) {
        state.docstring = "```";
        return "string";
      }
      if (stream.peek() === "|") {
        state.inTable = true;
        stream.next();
        return "punctuation";
      }
      if (stream.match(GHERKIN_TAG)) {
        state.onTagLine = true;
        return "tag";
      }
      if (stream.match(GHERKIN_SECTION)) return "keyword";
      if (stream.match(GHERKIN_STEP)) return "keyword";
    }

    if (stream.peek() === "#" && !state.inTable) {
      stream.skipToEnd();
      return "comment";
    }
    if (state.onTagLine && stream.match(GHERKIN_TAG)) return "tag";
    if (stream.peek() === ":" && !state.inTable) {
      stream.next();
      return "punctuation";
    }
    if (state.inTable && stream.peek() === "|") {
      stream.next();
      return "punctuation";
    }
    if (stream.match(GHERKIN_TEMPLATE_VAR)) return "property";
    if (stream.match(GHERKIN_OUTLINE_PARAM)) return "type";
    if (stream.peek() === '"') {
      stream.next();
      state.inString = true;
      return "string";
    }
    if (stream.match(GHERKIN_NUMBER)) return "number";

    stream.next();
    while (!stream.eol()) {
      const ch = stream.peek();
      if (!ch || /\s/.test(ch) || ch === '"' || ch === ":" || ch === "#") break;
      if (state.inTable && ch === "|") break;
      if (stream.match(GHERKIN_TEMPLATE_VAR, false)) break;
      if (stream.match(GHERKIN_OUTLINE_PARAM, false)) break;
      stream.next();
    }
    return null;
  },
};

/** Whether `source` looks like a Gherkin `.feature` document rather than TypeScript. */
export function looksLikeGherkin(source: string): boolean {
  for (const line of source.split("\n")) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith("#") || trimmed.startsWith("@")) continue;
    return /^(?:Feature|Rule|Background|Scenario(?:\s+(?:Outline|Template))?)\s*:/.test(trimmed);
  }
  return false;
}

export const codeHighlighter = tagHighlighter([
  { tag: [t.keyword, t.controlKeyword, t.moduleKeyword, t.operatorKeyword, t.definitionKeyword], class: "tok-keyword" },
  { tag: [t.string, t.special(t.string), t.regexp, t.attributeValue], class: "tok-string" },
  { tag: [t.number, t.bool, t.null, t.atom], class: "tok-number" },
  {
    tag: [t.function(t.variableName), t.function(t.propertyName), t.function(t.definition(t.variableName))],
    class: "tok-function",
  },
  { tag: [t.propertyName, t.attributeName], class: "tok-property" },
  { tag: [t.typeName, t.className, t.namespace], class: "tok-type" },
  { tag: [t.tagName, t.angleBracket], class: "tok-tag" },
  { tag: [t.comment, t.lineComment, t.blockComment, t.docComment, t.meta], class: "tok-comment" },
  { tag: [t.punctuation, t.separator, t.bracket, t.operator], class: "tok-punctuation" },
  { tag: t.invalid, class: "tok-invalid" },
]);

const typescriptParser = jsParser.configure({ dialect: "ts" });

// What @codemirror/lang-html nests inside HTML: scripts by their type, styles,
// and the style and event handler attributes.
const eventAttributes = (
  "beforeunload copy cut dragstart dragover dragleave dragenter dragend drag paste focus blur change click load " +
  "mousedown mouseenter mouseleave mouseup keydown keyup resize scroll unload"
)
  .split(" ")
  .map((name) => `on${name}`);

const nestedHtmlParser = htmlParser.configure({
  wrap: configureNesting(
    [
      {
        tag: "script",
        attrs: (attrs) => attrs.type == "text/typescript" || attrs.lang == "ts",
        parser: typescriptParser,
      },
      {
        tag: "script",
        attrs: (attrs) => attrs.type == "text/babel" || attrs.type == "text/jsx",
        parser: jsParser.configure({ dialect: "jsx" }),
      },
      {
        tag: "script",
        attrs: (attrs) => attrs.type == "text/typescript-jsx",
        parser: jsParser.configure({ dialect: "jsx ts" }),
      },
      {
        tag: "script",
        attrs: (attrs) => /^(importmap|speculationrules|application\/(.+\+)?json)$/i.test(attrs.type ?? ""),
        parser: jsParser.configure({ top: "SingleExpression" }),
      },
      {
        tag: "script",
        attrs: (attrs) =>
          !attrs.type || /^(?:text|application)\/(?:x-)?(?:java|ecma)script$|^module$|^$/i.test(attrs.type),
        parser: jsParser,
      },
      {
        tag: "style",
        attrs: (attrs) =>
          (!attrs.lang || attrs.lang == "css") && (!attrs.type || /^(text\/)?(x-)?(stylesheet|css)$/i.test(attrs.type)),
        parser: cssParser,
      },
    ],
    [
      { name: "style", parser: cssParser.configure({ top: "Styles" }) },
      ...eventAttributes.map((name) => ({ name, parser: jsParser })),
    ],
  ),
});

const PARSERS: Partial<Record<CodeLanguage, Parser>> = {
  typescript: typescriptParser,
  javascript: jsParser,
  json: jsonParser,
  html: nestedHtmlParser,
  xml: xmlParser,
};

const STREAMS: Partial<Record<CodeLanguage, [StreamParser<unknown>, Record<string, Tag>]>> = {
  toml: [toml, {}],
  shell: [shell, {}],
  yaml: [yaml, YAML_TOKENS],
  gherkin: [gherkinStreamParser as StreamParser<unknown>, GHERKIN_TOKENS],
  feature: [gherkinStreamParser as StreamParser<unknown>, GHERKIN_TOKENS],
};

/** `code`'s syntax tree for highlighting, or nothing for a language with none. */
export function syntaxTree(code: string, language: CodeLanguage): Tree | undefined {
  const parser = PARSERS[language];
  if (parser) return parser.parse(code);
  const stream = STREAMS[language];
  return stream && streamTree(code, ...stream);
}

// A tree of a CodeMirror 5 mode's tokens, built as @codemirror/language's
// StreamLanguage builds it outside an editor: a node type per token style,
// adjacent tokens of one style merged, lines past 10,000 characters left
// plain, and the mode given a tab size of 4 and an indent unit of 2 (4 to
// start).
const LEGACY_NAMES: Record<string, string> = {
  variable: "variableName",
  "variable-2": "variableName.special",
  "string-2": "string.special",
  def: "variableName.definition",
  tag: "tagName",
  attribute: "attributeName",
  type: "typeName",
  builtin: "variableName.standard",
  qualifier: "modifier",
  error: "invalid",
  header: "heading",
  property: "propertyName",
};

const tokenTypes: NodeType[] = [NodeType.none];
const typeIds = new Map<Record<string, Tag>, Map<string, number>>();

function tagsOf(style: string, extra: Record<string, Tag>): Tag[] {
  const found: Tag[] = [];
  for (const name of style.split(" ")) {
    let tags: Tag[] = [];
    for (const part of name.split(".")) {
      const value = (extra[part] ?? (t as Record<string, Tag | ((tag: Tag) => Tag) | undefined>)[part]) as
        | Tag
        | Tag[]
        | ((tag: Tag) => Tag)
        | undefined;
      if (!value) continue;
      if (typeof value == "function") tags = tags.map(value);
      else if (!tags.length) tags = Array.isArray(value) ? value : [value];
    }
    found.push(...tags);
  }
  return found;
}

function tokenType(style: string, extra: Record<string, Tag>): number {
  let ids = typeIds.get(extra);
  if (!ids) typeIds.set(extra, (ids = new Map()));
  let id = ids.get(style);
  if (id === undefined) {
    const legacy = LEGACY_NAMES[style];
    const tags = tagsOf(legacy ?? style, legacy ? {} : extra);
    const name = (legacy ?? style).replace(/ /g, "_");
    id = tags.length ? tokenTypes.length : 0;
    if (tags.length) tokenTypes.push(NodeType.define({ id, name, props: [styleTags({ [name]: tags })] }));
    ids.set(style, id);
  }
  return id;
}

function readToken(mode: StreamParser<unknown>, stream: StringStream, state: unknown): string | null {
  stream.start = stream.pos;
  for (let i = 0; i < 10; i++) {
    const style = mode.token(stream, state);
    if (stream.pos > stream.start) return style;
  }
  throw new Error("Stream parser failed to advance stream.");
}

function streamTree(code: string, mode: StreamParser<unknown>, extra: Record<string, Tag>): Tree {
  const state = mode.startState ? mode.startState(4) : true;
  const buffer: number[] = [];
  let lineStart = 0;
  for (const line of code.split("\n")) {
    const stream = new StringStream(line, 4, 2);
    if (stream.eol()) mode.blankLine?.(state, stream.indentUnit);
    while (!stream.eol()) {
      const style = readToken(mode, stream, state);
      if (style) {
        const id = tokenType(style, extra);
        const from = lineStart + stream.start;
        const to = lineStart + stream.pos;
        const last = buffer.length - 4;
        if (mode.mergeTokens !== false && last >= 0 && buffer[last] == id && buffer[last + 2] == from)
          buffer[last + 2] = to;
        else buffer.push(id, from, to, 4);
      }
      if (stream.start > 10_000) break;
    }
    lineStart += line.length + 1;
  }
  return Tree.build({ buffer, nodeSet: new NodeSet(tokenTypes), topID: 0, length: code.length });
}

/** The language a response body is in, from its content type or, failing that, its first character. */
export function languageOf(contentType: string | null | undefined, body = ""): CodeLanguage {
  const type = contentType?.toLowerCase() ?? "";
  if (type.includes("json")) return "json";
  if (type.includes("html")) return "html";
  if (type.includes("xml")) return "xml";
  if (type.includes("javascript")) return "javascript";
  if (type.includes("gherkin")) return "gherkin";
  if (type) return "text";
  const start = body.trimStart()[0];
  if (start === "{" || start === "[") return "json";
  if (start === "<") return body.trimStart().toLowerCase().startsWith("<?xml") ? "xml" : "html";
  if (looksLikeGherkin(body)) return "gherkin";
  return "text";
}

/** JSON re-indented for reading; anything that does not parse (a truncated preview) comes back unchanged. */
export function prettyJson(text: string): string {
  try {
    return JSON.stringify(JSON.parse(text), null, 2);
  } catch {
    return text;
  }
}
