import { describe, expect, test } from "bun:test";
import { htmlLanguage } from "@codemirror/lang-html";
import { javascriptLanguage, typescriptLanguage } from "@codemirror/lang-javascript";
import { jsonLanguage } from "@codemirror/lang-json";
import { xmlLanguage } from "@codemirror/lang-xml";
import { StreamLanguage } from "@codemirror/language";
import { shell } from "@codemirror/legacy-modes/mode/shell";
import { toml } from "@codemirror/legacy-modes/mode/toml";
import { yaml } from "@codemirror/legacy-modes/mode/yaml";
import type { Tree } from "@lezer/common";
import { highlightCode } from "@lezer/highlight";
import { gherkinLanguage } from "#/components/app/code/gherkin";
import { YAML_TOKENS, codeHighlighter, syntaxTree } from "#/components/app/code/syntax";
import type { CodeLanguage } from "#/components/app/code/syntax";

// The editor's languages, which static highlighting used before it parsed
// with the grammars alone: a code block must look the same either way.
const EDITOR = {
  typescript: typescriptLanguage.parser,
  javascript: javascriptLanguage.parser,
  json: jsonLanguage.parser,
  html: htmlLanguage.parser,
  xml: xmlLanguage.parser,
  toml: StreamLanguage.define(toml).parser,
  shell: StreamLanguage.define(shell).parser,
  yaml: StreamLanguage.define({ ...yaml, tokenTable: YAML_TOKENS }).parser,
  gherkin: gherkinLanguage.parser,
  feature: gherkinLanguage.parser,
};

function runs(code: string, tree: Tree): string[] {
  const out: string[] = [];
  highlightCode(
    code,
    tree,
    codeHighlighter,
    (text, classes) => out.push(`${classes}:${text}`),
    () => out.push("\n"),
  );
  return out;
}

const SAMPLES: Record<Exclude<CodeLanguage, "text">, string> = {
  typescript: `import { expect, test } from "@ferridriver/test";

// Signs in and lands on the dashboard.
test("sign in", async ({ page }) => {
  const user: { name: string } = { name: process.env.USER ?? "salama" };
  await page.goto(\`\${BASE_URL}/login\`);
  /* the button */
  await expect(page.getByRole("button", { name: /sign in/i })).toBeVisible();
  return 42 + 0x1f;
});
`,
  javascript: `export default async function check({ request }) {
  const response = await request.get("https://example.com/health", { timeout: 5000 });
  if (!response.ok()) throw new Error(\`status \${response.status()}\`);
  return { ok: true, items: [1, 2.5, null] };
}
`,
  json: `{
  "name": "acme",
  "checks": [{ "kind": "http", "intervalSeconds": 60, "enabled": true, "tags": null }],
  "nested": { "deep": [1, -2.5e3] }
}`,
  html: `<!doctype html>
<html lang="en">
  <head>
    <style>body { color: red; margin: 0 auto; }</style>
    <script type="module">import { start } from "./app.js"; start({ debug: false });</script>
    <script type="application/ld+json">{"@type": "WebSite", "url": "https://example.com"}</script>
    <script lang="ts">const answer: number = 42;</script>
  </head>
  <body onclick="track('click', 1)" style="padding: 4px">
    <!-- a comment -->
    <a href="https://example.com" class="link">Salama &amp; co</a>
  </body>
</html>
`,
  xml: `<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <!-- entries -->
  <entry id="1"><title type="text">Outage &amp; recovery</title><![CDATA[ raw <b> ]]></entry>
</feed>
`,
  toml: `# ferricheck.toml
[project]
org = "acme"
slug = "web"
retries = 2
enabled = true
started = 2026-11-14T10:00:00Z

[[checks]]
key = "home"
tags = ["smoke", 'prod']
`,
  shell: `#!/usr/bin/env bash
set -euo pipefail
export FERRICHECK_URL="https://example.com"
curl -fsSL "$FERRICHECK_URL/install.sh" | sh -s -- --version 0.6.0
if [ -n "\${CI:-}" ]; then ferricheck run --wait 25 'suite/*.spec.ts'; fi # in CI
echo $((1 + 2)) > out.txt
`,
  yaml: `# CI
name: monitor
on:
  push:
    branches: [main]
jobs:
  run:
    runs-on: ubuntu-latest
    env:
      API_TOKEN: \${{ secrets.API_TOKEN }}
    steps:
      - uses: actions/checkout@v4
      - run: ferricheck deploy --dry-run
        timeout-minutes: 10
        enabled: true
`,
  gherkin: `# Homepage health checks
@smoke @prod
Feature: Homepage health
  Background:
    Given I navigate to "{{BASE_URL}}/login"

  Rule: Authenticated access
    Scenario Outline: User signs in
      When I fill "Email" with "<email>"
      And I fill "Password" with "{{APP_PASSWORD}}"
      * I click "Sign in"
      Then the response status should be 200
      And I should see "Welcome"
      """
      Hello {{USER_NAME}} from <region>
      """

      Examples:
        | email             | region |
        | alice@example.com | eu     |
`,
  feature: `@regression
Feature: Checkout
  Scenario: Applies coupon
    Given I navigate to "https://shop.example.com/cart"
    When I click "Apply"
    Then "Total" should contain text "$19"
`,
};

describe("static highlighting matches the editor's", () => {
  for (const [language, code] of Object.entries(SAMPLES) as [Exclude<CodeLanguage, "text">, string][]) {
    test(language, () => {
      const tree = syntaxTree(code, language);
      expect(tree).toBeDefined();
      const expected = runs(code, EDITOR[language].parse(code));
      expect(expected.some((run) => !run.startsWith(":") && run !== "\n")).toBe(true);
      expect(runs(code, tree!)).toEqual(expected);
    });
  }

  test("plain text has no tree", () => {
    expect(syntaxTree("anything", "text")).toBeUndefined();
  });
});
