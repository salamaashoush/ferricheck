/** The reader's values a page may show; `var` refuses any other name. */
export const VALUES = ["origin", "org", "project"] as const;
export type ValueName = (typeof VALUES)[number];

/** What a page shows before the reader's own values arrive, and what its Markdown says. */
export const DEFAULT_VALUES: Record<ValueName, string> = {
  origin: "https://ferricheck.example.com",
  org: "acme",
  project: "storefront",
};

/** The languages a fence may name, and the highlighter's name for each. */
export const FENCE_LANGUAGES: Record<string, string> = {
  shell: "shell",
  sh: "shell",
  bash: "shell",
  toml: "toml",
  yaml: "yaml",
  yml: "yaml",
  json: "json",
  ts: "typescript",
  typescript: "typescript",
  js: "javascript",
  javascript: "javascript",
  html: "html",
  // Shown plain: no highlighter of ours reads them.
  sql: "text",
  terraform: "text",
  hcl: "text",
  text: "text",
};
