import { describe, expect, test } from "bun:test";
import { CompletionContext } from "@codemirror/autocomplete";
import { EditorState } from "@codemirror/state";
import { highlightCode } from "@lezer/highlight";
import {
  BDD_STEP_TEMPLATES,
  gherkinCompletionSource,
  gherkinExtension,
  gherkinLanguage,
  looksLikeGherkin,
} from "#/components/app/code/gherkin";
import { codeHighlighter, syntaxTree } from "#/components/app/code/syntax";

function tokens(code: string): { cls: string; text: string }[] {
  const tree = syntaxTree(code, "gherkin");
  expect(tree).toBeDefined();
  const out: { cls: string; text: string }[] = [];
  highlightCode(
    code,
    tree!,
    codeHighlighter,
    (text, classes) => out.push({ cls: classes, text }),
    () => {},
  );
  return out;
}

function completeAt(doc: string, pos: number, variables: string[] = [], secrets: string[] = [], explicit = false) {
  const state = EditorState.create({ doc, extensions: [gherkinLanguage, gherkinExtension(variables, secrets)] });
  const ctx = new CompletionContext(state, pos, explicit);
  const source = gherkinCompletionSource(variables, secrets);
  return source(ctx);
}

describe("Gherkin syntax highlighting", () => {
  test("highlights comments, tags, keywords, strings, docstrings, tables, params and {{VAR}}", () => {
    const feature = [
      "# Smoke suite",
      "@smoke @critical",
      "Feature: Sign in",
      "  Background:",
      '    Given I navigate to "{{BASE_URL}}/login"',
      "  Rule: Valid credentials",
      "    Scenario Outline: Member logs in",
      '      When I fill "Email" with "<email>"',
      '      And I fill "Password" with "{{SECRET_PASS}}"',
      '      * I click "Sign in"',
      "      Then the response status should be 200",
      '      But I should not see "Invalid \\"password\\""',
      '      """',
      "      Welcome {{USER_NAME}} (<email>)",
      '      """',
      "      Examples:",
      "        | email             | code |",
      "        | alice@example.com | 200  |",
    ].join("\n");

    const list = tokens(feature);
    const has = (cls: string, text: string) => list.some((tok) => tok.cls === cls && tok.text.includes(text));

    expect(has("tok-comment", "# Smoke suite")).toBe(true);
    expect(has("tok-tag", "@smoke")).toBe(true);
    expect(has("tok-tag", "@critical")).toBe(true);
    expect(has("tok-keyword", "Feature")).toBe(true);
    expect(has("tok-keyword", "Background")).toBe(true);
    expect(has("tok-keyword", "Rule")).toBe(true);
    expect(has("tok-keyword", "Scenario Outline")).toBe(true);
    expect(has("tok-keyword", "Examples")).toBe(true);
    expect(has("tok-keyword", "Given")).toBe(true);
    expect(has("tok-keyword", "When")).toBe(true);
    expect(has("tok-keyword", "Then")).toBe(true);
    expect(has("tok-keyword", "And")).toBe(true);
    expect(has("tok-keyword", "But")).toBe(true);
    expect(has("tok-keyword", "*")).toBe(true);
    expect(has("tok-property", "{{BASE_URL}}")).toBe(true);
    expect(has("tok-property", "{{SECRET_PASS}}")).toBe(true);
    expect(has("tok-property", "{{USER_NAME}}")).toBe(true);
    expect(has("tok-type", "<email>")).toBe(true);
    expect(has("tok-string", "/login")).toBe(true);
    expect(has("tok-string", '"""')).toBe(true);
    expect(has("tok-punctuation", "|")).toBe(true);
    expect(has("tok-number", "200")).toBe(true);
    // Email address in a table cell must not be misclassified as a @tag.
    expect(list.some((tok) => tok.cls === "tok-tag" && tok.text.includes("@example.com"))).toBe(false);
  });

  test("looksLikeGherkin distinguishes .feature documents from TypeScript", () => {
    expect(looksLikeGherkin("# header\n@smoke\nFeature: Home\n  Scenario: Loads\n")).toBe(true);
    expect(looksLikeGherkin('Scenario: Quick check\n  Given I navigate to "https://example.com"\n')).toBe(true);
    expect(looksLikeGherkin("import { test, expect } from '@ferridriver/test';\ntest('home', async () => {});")).toBe(
      false,
    );
    expect(looksLikeGherkin("await page.goto('https://example.com/');")).toBe(false);
  });
});

describe("Gherkin autocompletion", () => {
  test("suggests built-in ferridriver-bdd steps after Given/When/Then/And/But/*", () => {
    const doc = "Feature: Home\n  Scenario: Loads\n    Given I nav";
    const result = completeAt(doc, doc.length);
    expect(result).not.toBeNull();
    expect(result!.from).toBe(doc.indexOf("I nav"));
    expect(result!.options.length).toBe(BDD_STEP_TEMPLATES.length);

    const nav = result!.options.find((o) => o.label.includes("navigate"));
    const assertion = result!.options.find((o) => o.label.includes("page title"));
    expect(nav).toBeDefined();
    expect(assertion).toBeDefined();
    // Given boosts navigation steps above assertions.
    expect((nav!.boost ?? 0) > (assertion!.boost ?? 0)).toBe(true);

    const thenDoc = "Feature: Home\n  Scenario: Loads\n    Then the ";
    const thenResult = completeAt(thenDoc, thenDoc.length);
    expect(thenResult).not.toBeNull();
    const thenAssert = thenResult!.options.find((o) => o.label.includes("page title"));
    const thenNav = thenResult!.options.find((o) => o.label.includes("navigate"));
    expect((thenAssert!.boost ?? 0) > (thenNav!.boost ?? 0)).toBe(true);
  });

  test("suggests {{VAR}} placeholders with variable vs secret details", () => {
    const doc = 'Feature: Auth\n  Scenario: Login\n    Given I navigate to "{{BA';
    const result = completeAt(doc, doc.length, ["BASE_URL", "API_SECRET"], ["API_SECRET"]);
    expect(result).not.toBeNull();
    expect(result!.from).toBe(doc.indexOf("{{") + 2);
    const baseVar = result!.options.find((o) => o.label === "BASE_URL");
    const secretVar = result!.options.find((o) => o.label === "API_SECRET");
    expect(baseVar?.detail).toBe("variable");
    expect(baseVar?.apply).toBe("BASE_URL}}");
    expect(secretVar?.detail).toBe("secret");
    expect(secretVar?.apply).toBe("API_SECRET}}");
  });

  test("does not double-close braces when }} already follows cursor", () => {
    const doc = 'Given I fill "Email" with "{{}}"';
    const cursor = doc.indexOf("{{") + 2;
    const result = completeAt(doc, cursor, ["TEST_EMAIL"], []);
    expect(result).not.toBeNull();
    expect(result!.options[0]?.apply).toBe("TEST_EMAIL");
  });

  test("suggests Gherkin keywords at the start of a line", () => {
    const doc = "Feature: Demo\n  Scen";
    const result = completeAt(doc, doc.length);
    expect(result).not.toBeNull();
    expect(result!.options.some((o) => o.label === "Scenario:")).toBe(true);
    expect(result!.options.some((o) => o.label === "Scenario Outline:")).toBe(true);
  });
});
