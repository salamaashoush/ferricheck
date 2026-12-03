import { javascript } from "@codemirror/lang-javascript";
import { html } from "@codemirror/lang-html";
import { json } from "@codemirror/lang-json";
import { xml } from "@codemirror/lang-xml";
import { LanguageSupport, StreamLanguage } from "@codemirror/language";
import { shell } from "@codemirror/legacy-modes/mode/shell";
import { toml } from "@codemirror/legacy-modes/mode/toml";
import { yaml } from "@codemirror/legacy-modes/mode/yaml";
import { gherkinSupport } from "#/components/app/code/gherkin";
import { YAML_TOKENS } from "#/components/app/code/syntax";
import type { CodeLanguage } from "#/components/app/code/syntax";

const tomlLanguage = StreamLanguage.define(toml);
const shellLanguage = StreamLanguage.define(shell);
const yamlLanguage = StreamLanguage.define({ ...yaml, tokenTable: YAML_TOKENS });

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
    case "gherkin":
    case "feature":
      return gherkinSupport();
    case "text":
      return [];
  }
}
