import { javascript, javascriptLanguage, typescriptLanguage } from "@codemirror/lang-javascript";
import { html, htmlLanguage } from "@codemirror/lang-html";
import { json, jsonLanguage } from "@codemirror/lang-json";
import { xml, xmlLanguage } from "@codemirror/lang-xml";
import { LanguageSupport, StreamLanguage } from "@codemirror/language";
import { shell } from "@codemirror/legacy-modes/mode/shell";
import { toml } from "@codemirror/legacy-modes/mode/toml";
import { yaml } from "@codemirror/legacy-modes/mode/yaml";
import { tagHighlighter, tags as t } from "@lezer/highlight";
import type { Parser } from "@lezer/common";

export type CodeLanguage = "typescript" | "javascript" | "json" | "html" | "xml" | "toml" | "shell" | "yaml" | "text";

const tomlLanguage = StreamLanguage.define(toml);
const shellLanguage = StreamLanguage.define(shell);
// The YAML mode names a key an atom and its colon meta, which would draw keys
// as numbers and colons as comments.
const yamlLanguage = StreamLanguage.define({ ...yaml, tokenTable: { atom: t.propertyName, meta: t.punctuation } });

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

export function languageSupport(language: CodeLanguage): LanguageSupport | [] {
  switch (language) {
    case "typescript":
      return javascript({ typescript: true });
    case "javascript":
      return javascript();
    case "json":
      return json();
    case "html":
      return html();
    case "xml":
      return xml();
    case "toml":
      return new LanguageSupport(tomlLanguage);
    case "shell":
      return new LanguageSupport(shellLanguage);
    case "yaml":
      return new LanguageSupport(yamlLanguage);
    case "text":
      return [];
  }
}

export function parserFor(language: CodeLanguage): Parser | undefined {
  switch (language) {
    case "typescript":
      return typescriptLanguage.parser;
    case "javascript":
      return javascriptLanguage.parser;
    case "json":
      return jsonLanguage.parser;
    case "html":
      return htmlLanguage.parser;
    case "xml":
      return xmlLanguage.parser;
    case "toml":
      return tomlLanguage.parser;
    case "shell":
      return shellLanguage.parser;
    case "yaml":
      return yamlLanguage.parser;
    case "text":
      return undefined;
  }
}

/** The language a response body is in, from its content type or, failing that, its first character. */
export function languageOf(contentType: string | null | undefined, body = ""): CodeLanguage {
  const type = contentType?.toLowerCase() ?? "";
  if (type.includes("json")) return "json";
  if (type.includes("html")) return "html";
  if (type.includes("xml")) return "xml";
  if (type.includes("javascript")) return "javascript";
  if (type) return "text";
  const start = body.trimStart()[0];
  if (start === "{" || start === "[") return "json";
  if (start === "<") return body.trimStart().toLowerCase().startsWith("<?xml") ? "xml" : "html";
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
