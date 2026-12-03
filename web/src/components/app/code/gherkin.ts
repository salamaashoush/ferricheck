import type { Completion, CompletionContext, CompletionResult } from "@codemirror/autocomplete";
import { LanguageSupport, StreamLanguage } from "@codemirror/language";
import { EditorState } from "@codemirror/state";
import type { Extension } from "@codemirror/state";
import { GHERKIN_TOKENS, gherkinStreamParser, looksLikeGherkin } from "#/components/app/code/syntax";

export { GHERKIN_TOKENS, gherkinStreamParser, looksLikeGherkin };
export type { GherkinState } from "#/components/app/code/syntax";

/** CodeMirror 6 StreamLanguage for Gherkin `.feature` files. */
export const gherkinLanguage = StreamLanguage.define({
  ...gherkinStreamParser,
  tokenTable: GHERKIN_TOKENS,
});

/** LanguageSupport wrapping `gherkinLanguage` for CodeMirror 6 editors. */
export function gherkinSupport(): LanguageSupport {
  return new LanguageSupport(gherkinLanguage);
}

export type BddStepCategory = "navigation" | "action" | "wait" | "assertion";

export interface BddStepTemplate {
  label: string;
  apply: string;
  category: BddStepCategory;
  detail: string;
  info: string;
}

/** Built-in declarative steps supported out of the box by `ferridriver-bdd`. */
export const BDD_STEP_TEMPLATES: readonly BddStepTemplate[] = [
  // Navigation
  {
    label: 'I navigate to "<url>"',
    apply: 'I navigate to "https://example.com/"',
    category: "navigation",
    detail: "Navigation",
    info: "Open a URL in the active browser tab. Supports {{VAR}} placeholders.",
  },
  {
    label: 'I go to "<url>"',
    apply: 'I go to "https://example.com/"',
    category: "navigation",
    detail: "Navigation",
    info: "Alias for navigating to a URL.",
  },
  {
    label: "I reload the page",
    apply: "I reload the page",
    category: "navigation",
    detail: "Navigation",
    info: "Reload the current page and wait for load.",
  },
  {
    label: "I go back",
    apply: "I go back",
    category: "navigation",
    detail: "Navigation",
    info: "Navigate back in browser history.",
  },
  {
    label: "I go forward",
    apply: "I go forward",
    category: "navigation",
    detail: "Navigation",
    info: "Navigate forward in browser history.",
  },
  {
    label: "I switch to tab <index>",
    apply: "I switch to tab 1",
    category: "navigation",
    detail: "Navigation",
    info: "Switch focus to another browser tab by 0-based index.",
  },

  // Interactions
  {
    label: 'I click "<target>"',
    apply: 'I click "Sign in"',
    category: "action",
    detail: "Action",
    info: "Click a button, link, or selector.",
  },
  {
    label: 'I double click "<target>"',
    apply: 'I double click "Item"',
    category: "action",
    detail: "Action",
    info: "Double-click an element matching text or selector.",
  },
  {
    label: 'I right click "<target>"',
    apply: 'I right click "Item"',
    category: "action",
    detail: "Action",
    info: "Open the context menu on an element.",
  },
  {
    label: 'I fill "<field>" with "<value>"',
    apply: 'I fill "Email" with "{{TEST_EMAIL}}"',
    category: "action",
    detail: "Action",
    info: "Clear and fill an input matching label, placeholder, or selector.",
  },
  {
    label: 'I type "<text>" into "<field>"',
    apply: 'I type "search term" into "Search"',
    category: "action",
    detail: "Action",
    info: "Type text key-by-key into a field.",
  },
  {
    label: 'I clear "<field>"',
    apply: 'I clear "Search"',
    category: "action",
    detail: "Action",
    info: "Clear the contents of an input field.",
  },
  {
    label: 'I press "<key>"',
    apply: 'I press "Enter"',
    category: "action",
    detail: "Action",
    info: "Press a keyboard key (Enter, Escape, Tab, ArrowDown, etc.).",
  },
  {
    label: 'I press "<key>" on "<target>"',
    apply: 'I press "Enter" on "Search"',
    category: "action",
    detail: "Action",
    info: "Focus an element and press a keyboard key.",
  },
  {
    label: 'I select "<option>" from "<dropdown>"',
    apply: 'I select "United States" from "Country"',
    category: "action",
    detail: "Action",
    info: "Choose an option in a <select> dropdown.",
  },
  {
    label: 'I check "<checkbox>"',
    apply: 'I check "Remember me"',
    category: "action",
    detail: "Action",
    info: "Ensure a checkbox or radio button is checked.",
  },
  {
    label: 'I uncheck "<checkbox>"',
    apply: 'I uncheck "Remember me"',
    category: "action",
    detail: "Action",
    info: "Ensure a checkbox is unchecked.",
  },
  {
    label: 'I hover over "<target>"',
    apply: 'I hover over "Menu"',
    category: "action",
    detail: "Action",
    info: "Move the pointer over an element to trigger hover menus or tooltips.",
  },
  {
    label: 'I focus "<target>"',
    apply: 'I focus "Email"',
    category: "action",
    detail: "Action",
    info: "Move keyboard focus to an element.",
  },
  {
    label: 'I scroll to "<target>"',
    apply: 'I scroll to "Footer"',
    category: "action",
    detail: "Action",
    info: "Scroll the page until the target element is in view.",
  },
  {
    label: 'I attach file "<path>" to "<input>"',
    apply: 'I attach file "sample.pdf" to "Upload"',
    category: "action",
    detail: "Action",
    info: "Attach a file to a file input.",
  },

  // Waits
  {
    label: 'I wait for "<target>" to be visible',
    apply: 'I wait for "Dashboard" to be visible',
    category: "wait",
    detail: "Wait",
    info: "Wait until an element or text becomes visible.",
  },
  {
    label: 'I wait for "<target>" to disappear',
    apply: 'I wait for "Loading" to disappear',
    category: "wait",
    detail: "Wait",
    info: "Wait until a spinner or element is hidden or detached.",
  },
  {
    label: "I wait for the page to load",
    apply: "I wait for the page to load",
    category: "wait",
    detail: "Wait",
    info: "Wait for navigation and network idle.",
  },
  {
    label: "I wait <ms> ms",
    apply: "I wait 1000 ms",
    category: "wait",
    detail: "Wait",
    info: "Pause execution for a fixed number of milliseconds.",
  },

  // Assertions
  {
    label: 'I should see "<text>"',
    apply: 'I should see "Welcome"',
    category: "assertion",
    detail: "Assertion",
    info: "Assert that visible text appears on the page.",
  },
  {
    label: 'I should not see "<text>"',
    apply: 'I should not see "Error"',
    category: "assertion",
    detail: "Assertion",
    info: "Assert that text is not visible on the page.",
  },
  {
    label: '"<selector>" should be visible',
    apply: '"h1" should be visible',
    category: "assertion",
    detail: "Assertion",
    info: "Assert that an element matching selector is visible.",
  },
  {
    label: '"<selector>" should be hidden',
    apply: '".spinner" should be hidden',
    category: "assertion",
    detail: "Assertion",
    info: "Assert that an element matching selector is hidden or absent.",
  },
  {
    label: '"<selector>" should contain text "<text>"',
    apply: '"#greeting" should contain text "Welcome"',
    category: "assertion",
    detail: "Assertion",
    info: "Assert that an element contains the given substring.",
  },
  {
    label: '"<selector>" should have text "<text>"',
    apply: '"h1" should have text "Example Domain"',
    category: "assertion",
    detail: "Assertion",
    info: "Assert that an element matches the exact text.",
  },
  {
    label: '"<selector>" should have value "<value>"',
    apply: '"#email" should have value "{{TEST_EMAIL}}"',
    category: "assertion",
    detail: "Assertion",
    info: "Assert an input element's current value.",
  },
  {
    label: '"<selector>" should be empty',
    apply: '"#search" should be empty',
    category: "assertion",
    detail: "Assertion",
    info: "Assert an input or container has no value or text.",
  },
  {
    label: '"<selector>" should be checked',
    apply: '"#remember" should be checked',
    category: "assertion",
    detail: "Assertion",
    info: "Assert a checkbox or radio control is checked.",
  },
  {
    label: '"<selector>" should not be checked',
    apply: '"#remember" should not be checked',
    category: "assertion",
    detail: "Assertion",
    info: "Assert a checkbox or radio control is unchecked.",
  },
  {
    label: '"<selector>" should be enabled',
    apply: '"button[type=submit]" should be enabled',
    category: "assertion",
    detail: "Assertion",
    info: "Assert a control is enabled and interactive.",
  },
  {
    label: '"<selector>" should be disabled',
    apply: '"button[type=submit]" should be disabled',
    category: "assertion",
    detail: "Assertion",
    info: "Assert a control is disabled.",
  },
  {
    label: 'there should be <count> "<selector>" elements',
    apply: 'there should be 3 ".product-card" elements',
    category: "assertion",
    detail: "Assertion",
    info: "Assert the exact number of matching elements on the page.",
  },
  {
    label: 'the page title should be "<title>"',
    apply: 'the page title should be "Example Domain"',
    category: "assertion",
    detail: "Assertion",
    info: "Assert the document title equals the expected string.",
  },
  {
    label: 'the page title should contain "<text>"',
    apply: 'the page title should contain "Example"',
    category: "assertion",
    detail: "Assertion",
    info: "Assert the document title contains the expected substring.",
  },
  {
    label: 'the URL should be "<url>"',
    apply: 'the URL should be "https://example.com/dashboard"',
    category: "assertion",
    detail: "Assertion",
    info: "Assert the current page URL equals the expected address.",
  },
  {
    label: 'the URL should contain "<path>"',
    apply: 'the URL should contain "/dashboard"',
    category: "assertion",
    detail: "Assertion",
    info: "Assert the current page URL contains a substring.",
  },
  {
    label: "the response status should be <status>",
    apply: "the response status should be 200",
    category: "assertion",
    detail: "Assertion",
    info: "Assert the HTTP status code of the last navigation response.",
  },
];

export const GHERKIN_KEYWORDS: readonly Completion[] = [
  { label: "Feature:", apply: "Feature: ", type: "keyword", detail: "Top-level feature", boost: 3 },
  { label: "Rule:", apply: "Rule: ", type: "keyword", detail: "Business rule group", boost: 1 },
  { label: "Background:", apply: "Background:\n    Given ", type: "keyword", detail: "Shared setup", boost: 2 },
  { label: "Scenario:", apply: "Scenario: ", type: "keyword", detail: "Test scenario", boost: 3 },
  {
    label: "Scenario Outline:",
    apply: "Scenario Outline: ",
    type: "keyword",
    detail: "Parameterized scenario",
    boost: 2,
  },
  { label: "Examples:", apply: "Examples:\n      | ", type: "keyword", detail: "Outline data table", boost: 1 },
  { label: "Given", apply: "Given ", type: "keyword", detail: "Precondition step", boost: 3 },
  { label: "When", apply: "When ", type: "keyword", detail: "Action step", boost: 3 },
  { label: "Then", apply: "Then ", type: "keyword", detail: "Assertion step", boost: 3 },
  { label: "And", apply: "And ", type: "keyword", detail: "Continue previous step", boost: 2 },
  { label: "But", apply: "But ", type: "keyword", detail: "Contrast step", boost: 1 },
];

function boostForKeyword(keyword: string, category: BddStepCategory): number {
  switch (keyword) {
    case "Given":
      return category === "navigation" ? 3 : category === "action" ? 1 : 0;
    case "When":
      return category === "action" ? 3 : category === "wait" ? 2 : category === "navigation" ? 1 : 0;
    case "Then":
      return category === "assertion" ? 3 : category === "wait" ? 1 : 0;
    default:
      return 1;
  }
}

/**
 * CodeMirror 6 completion source for `ferridriver-bdd` Gherkin features:
 * - `{{VAR}}` project/check variable & secret placeholders
 * - Built-in `ferridriver-bdd` declarative steps after `Given` / `When` / `Then` / `And` / `But` / `*`
 * - Gherkin section & step keywords at the beginning of a line
 */
export function gherkinCompletionSource(
  variables: readonly string[] = [],
  secrets: readonly string[] = [],
): (context: CompletionContext) => CompletionResult | null {
  const secretSet = new Set(secrets);
  return (context: CompletionContext): CompletionResult | null => {
    // 1. {{VAR}} template placeholder completion anywhere in the feature file.
    const template = context.matchBefore(/\{\{\w*/);
    if (template) {
      if (variables.length === 0) return null;
      const after = context.state.sliceDoc(context.pos, context.pos + 2);
      return {
        from: template.from + 2,
        options: variables.map((name): Completion => ({
          label: name,
          type: "variable",
          detail: secretSet.has(name) ? "secret" : "variable",
          apply: after === "}}" ? name : `${name}}}`,
        })),
        validFor: /^\w*$/,
      };
    }

    const line = context.state.doc.lineAt(context.pos);
    const beforeCursor = line.text.slice(0, context.pos - line.from);

    // 2. Built-in ferridriver-bdd declarative steps after a step keyword.
    const stepMatch = /^(\s*)(Given|When|Then|And|But|\*)\s+(.*)$/.exec(beforeCursor);
    if (stepMatch) {
      const keyword = stepMatch[2]!;
      const typed = stepMatch[3] ?? "";
      const stepFrom = line.from + beforeCursor.length - typed.length;
      return {
        from: stepFrom,
        options: BDD_STEP_TEMPLATES.map((step): Completion => ({
          label: step.label,
          apply: step.apply,
          type: "function",
          detail: step.detail,
          info: step.info,
          boost: boostForKeyword(keyword, step.category),
        })),
        validFor: /^[^\n]*$/,
      };
    }

    // 3. Gherkin keywords at the start of a line.
    const kwMatch = /^(\s*)([A-Za-z]*)$/.exec(beforeCursor);
    if (kwMatch && (kwMatch[2]!.length > 0 || context.explicit)) {
      const from = line.from + kwMatch[1]!.length;
      return {
        from,
        options: [...GHERKIN_KEYWORDS],
        validFor: /^[A-Za-z ]*$/,
      };
    }

    return null;
  };
}

/** CodeMirror 6 intelligence extension for Gherkin `.feature` editors. */
export function gherkinExtension(variables: readonly string[] = [], secrets: readonly string[] = []): Extension {
  const source = gherkinCompletionSource(variables, secrets);
  return EditorState.languageData.of(() => [{ autocomplete: source }]);
}
