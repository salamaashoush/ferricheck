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

export type BddStepCategory = "navigation" | "setup" | "action" | "wait" | "assertion";

export type BddStepModule =
  | "navigation"
  | "interaction"
  | "keyboard"
  | "assertion"
  | "wait"
  | "api"
  | "cookie"
  | "dialog"
  | "emulation"
  | "file"
  | "frame"
  | "javascript"
  | "mouse"
  | "network"
  | "screenshot"
  | "storage"
  | "variable"
  | "window";

export interface BddStepTemplate {
  label: string;
  apply: string;
  module: BddStepModule;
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
    module: "navigation",
    category: "navigation",
    detail: "Navigation",
    info: "Open a URL in the active browser tab. Supports {{VAR}} placeholders.",
  },
  {
    label: "I go back",
    apply: "I go back",
    module: "navigation",
    category: "navigation",
    detail: "Navigation",
    info: "Navigate back in browser history.",
  },
  {
    label: "I go forward",
    apply: "I go forward",
    module: "navigation",
    category: "navigation",
    detail: "Navigation",
    info: "Navigate forward in browser history.",
  },
  {
    label: "I reload the page",
    apply: "I reload the page",
    module: "navigation",
    category: "navigation",
    detail: "Navigation",
    info: "Reload the current page and wait for load.",
  },
  {
    label: 'the URL should be "<url>"',
    apply: 'the URL should be "https://example.com/dashboard"',
    module: "navigation",
    category: "assertion",
    detail: "Navigation",
    info: "Assert the current page URL equals the expected address.",
  },
  {
    label: 'the URL should contain "<path>"',
    apply: 'the URL should contain "/dashboard"',
    module: "navigation",
    category: "assertion",
    detail: "Navigation",
    info: "Assert the current page URL contains a substring.",
  },
  {
    label: 'the URL should not be "<url>"',
    apply: 'the URL should not be "https://example.com/login"',
    module: "navigation",
    category: "assertion",
    detail: "Navigation",
    info: "Assert the current page URL does not equal the given address.",
  },
  {
    label: 'the URL should not contain "<path>"',
    apply: 'the URL should not contain "/login"',
    module: "navigation",
    category: "assertion",
    detail: "Navigation",
    info: "Assert the current page URL does not contain a substring.",
  },

  // Interaction
  {
    label: 'I click "<selector>"',
    apply: 'I click "button[type=submit]"',
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Click an element matching the selector.",
  },
  {
    label: 'I click the "<name>" button',
    apply: 'I click the "Sign in" button',
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Click a button matching the accessible name.",
  },
  {
    label: 'I click the "<name>" link',
    apply: 'I click the "Sign in" link',
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Click a link matching the accessible name.",
  },
  {
    label: 'I click the first "<selector>"',
    apply: 'I click the first ".item"',
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Click the first matching element.",
  },
  {
    label: 'I click the last "<selector>"',
    apply: 'I click the last ".item"',
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Click the last matching element.",
  },
  {
    label: 'I click the <index>th "<selector>"',
    apply: 'I click the 2th ".item"',
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Click the 1-based nth matching element.",
  },
  {
    label: 'I double click "<selector>"',
    apply: 'I double click ".item"',
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Double-click an element matching the selector.",
  },
  {
    label: 'I right click "<selector>"',
    apply: 'I right click ".item"',
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Open the context menu on an element.",
  },
  {
    label: 'I tap "<selector>"',
    apply: 'I tap "button.submit"',
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Send a touch tap event to an element.",
  },
  {
    label: 'I fill "<selector>" with "<value>"',
    apply: 'I fill "#email" with "{{TEST_EMAIL}}"',
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Clear and fill an input matching the selector.",
  },
  {
    label: 'I fill the "<label>" field with "<value>"',
    apply: 'I fill the "Email" field with "{{TEST_EMAIL}}"',
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Fill an input resolved by its accessible label.",
  },
  {
    label: 'I type "<text>" into "<selector>"',
    apply: 'I type "search term" into "#search"',
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Type text key-by-key into a field.",
  },
  {
    label: 'I clear "<selector>"',
    apply: 'I clear "#search"',
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Clear the contents of an input field.",
  },
  {
    label: 'I select "<option>" from "<selector>"',
    apply: 'I select "United States" from "#country"',
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Choose an option in a <select> dropdown.",
  },
  {
    label: 'I check "<selector>"',
    apply: 'I check "#remember"',
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Ensure a checkbox or radio button is checked.",
  },
  {
    label: 'I uncheck "<selector>"',
    apply: 'I uncheck "#remember"',
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Ensure a checkbox is unchecked.",
  },
  {
    label: 'I hover over "<selector>"',
    apply: 'I hover over ".menu-trigger"',
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Move the pointer over an element to trigger hover menus or tooltips.",
  },
  {
    label: 'I focus on "<selector>"',
    apply: 'I focus on "#email"',
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Move keyboard focus to an element.",
  },
  {
    label: 'I blur "<selector>"',
    apply: 'I blur "#email"',
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Remove keyboard focus from an element.",
  },
  {
    label: "I scroll down",
    apply: "I scroll down",
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Scroll the active viewport downward.",
  },
  {
    label: "I scroll up",
    apply: "I scroll up",
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Scroll the active viewport upward.",
  },
  {
    label: 'I scroll to "<selector>"',
    apply: 'I scroll to "footer"',
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Scroll the page until the target element is in view.",
  },
  {
    label: 'I drag "<source>" to "<target>"',
    apply: 'I drag "#item-1" to "#dropzone"',
    module: "interaction",
    category: "action",
    detail: "Interaction",
    info: "Drag a source element onto a target element.",
  },

  // Keyboard
  {
    label: 'I press "<key>"',
    apply: 'I press "Enter"',
    module: "keyboard",
    category: "action",
    detail: "Keyboard",
    info: "Press a keyboard key (Enter, Escape, Tab, ArrowDown, etc.).",
  },
  {
    label: 'I press "<key>" on "<selector>"',
    apply: 'I press "Enter" on "#search"',
    module: "keyboard",
    category: "action",
    detail: "Keyboard",
    info: "Focus an element and press a keyboard key.",
  },
  {
    label: 'I type "<text>"',
    apply: 'I type "hello world"',
    module: "keyboard",
    category: "action",
    detail: "Keyboard",
    info: "Type text directly into the currently focused element.",
  },
  {
    label: 'I press "<key>" with modifier "<modifier>"',
    apply: 'I press "a" with modifier "Control"',
    module: "keyboard",
    category: "action",
    detail: "Keyboard",
    info: "Press a key while holding a modifier (Control, Meta, Shift, Alt).",
  },

  // Wait
  {
    label: 'I wait for "<selector>" to be visible',
    apply: 'I wait for "#dashboard" to be visible',
    module: "wait",
    category: "wait",
    detail: "Wait",
    info: "Wait until an element matching the selector becomes visible.",
  },
  {
    label: 'I wait for "<selector>" to be hidden',
    apply: 'I wait for ".spinner" to be hidden',
    module: "wait",
    category: "wait",
    detail: "Wait",
    info: "Wait until an element is hidden or detached.",
  },
  {
    label: 'I wait for "<selector>"',
    apply: 'I wait for "#content"',
    module: "wait",
    category: "wait",
    detail: "Wait",
    info: "Wait for an element matching the selector to appear.",
  },
  {
    label: 'I wait for "<selector>" to contain "<text>"',
    apply: 'I wait for "#status" to contain "Ready"',
    module: "wait",
    category: "wait",
    detail: "Wait",
    info: "Wait until an element contains the given text.",
  },
  {
    label: "I wait for the page to load",
    apply: "I wait for the page to load",
    module: "wait",
    category: "wait",
    detail: "Wait",
    info: "Wait for page navigation and load event.",
  },
  {
    label: 'I wait for load state "<state>"',
    apply: 'I wait for load state "networkidle"',
    module: "wait",
    category: "wait",
    detail: "Wait",
    info: 'Wait for a specific load state ("load", "domcontentloaded", "networkidle").',
  },
  {
    label: 'I wait for URL to contain "<text>"',
    apply: 'I wait for URL to contain "/dashboard"',
    module: "wait",
    category: "wait",
    detail: "Wait",
    info: "Wait until the current page URL includes the substring.",
  },
  {
    label: "I wait <ms> milliseconds",
    apply: "I wait 500 milliseconds",
    module: "wait",
    category: "wait",
    detail: "Wait",
    info: "Pause execution for a fixed number of milliseconds.",
  },
  {
    label: "I wait <seconds> seconds",
    apply: "I wait 2 seconds",
    module: "wait",
    category: "wait",
    detail: "Wait",
    info: "Pause execution for a fixed number of seconds.",
  },
  {
    label: "within <seconds> seconds, <step>",
    apply: 'within 5 seconds, "h1" should have text "Ready"',
    module: "wait",
    category: "wait",
    detail: "Wait",
    info: "Retry an assertion or step until it succeeds within the given timeout.",
  },

  // Assertion
  {
    label: 'I should see "<text>"',
    apply: 'I should see "Welcome"',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert that visible text appears on the page.",
  },
  {
    label: 'I should not see "<text>"',
    apply: 'I should not see "Error"',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert that text is not visible on the page.",
  },
  {
    label: '"<selector>" should be visible',
    apply: '"h1" should be visible',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert that an element matching selector is visible.",
  },
  {
    label: '"<selector>" should not be visible',
    apply: '".error-banner" should not be visible',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert that an element is not visible.",
  },
  {
    label: '"<selector>" should be hidden',
    apply: '".spinner" should be hidden',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert that an element matching selector is hidden or absent.",
  },
  {
    label: '"<selector>" should not be hidden',
    apply: '"#modal" should not be hidden',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert that an element is not hidden.",
  },
  {
    label: '"<selector>" should contain text "<text>"',
    apply: '"#greeting" should contain text "Welcome"',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert that an element contains the given substring.",
  },
  {
    label: '"<selector>" should not contain text "<text>"',
    apply: '"#greeting" should not contain text "Error"',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert that an element does not contain the given substring.",
  },
  {
    label: '"<selector>" should have text "<text>"',
    apply: '"h1" should have text "Example Domain"',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert that an element matches the exact text.",
  },
  {
    label: '"<selector>" should not have text "<text>"',
    apply: '"h1" should not have text "Loading"',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert that an element does not match the exact text.",
  },
  {
    label: '"<selector>" should have value "<value>"',
    apply: '"#email" should have value "{{TEST_EMAIL}}"',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert an input element's current value.",
  },
  {
    label: '"<selector>" should not have value "<value>"',
    apply: '"#email" should not have value ""',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert an input element's value differs from the expected value.",
  },
  {
    label: '"<selector>" should have attribute "<attr>" with value "<value>"',
    apply: '"a.docs" should have attribute "href" with value "/docs"',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert an element has an HTML attribute with the given value.",
  },
  {
    label: '"<selector>" should not have attribute "<attr>"',
    apply: '"button.submit" should not have attribute "disabled"',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert an element does not have the given HTML attribute.",
  },
  {
    label: '"<selector>" should have class "<class>"',
    apply: '"nav a.active" should have class "active"',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert an element has the given CSS class.",
  },
  {
    label: '"<selector>" should not have class "<class>"',
    apply: '"#form" should not have class "has-error"',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert an element does not have the given CSS class.",
  },
  {
    label: '"<selector>" should be empty',
    apply: '"#search" should be empty',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert an input or container has no value or text.",
  },
  {
    label: '"<selector>" should not be empty',
    apply: '"#results" should not be empty',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert an input or container has content.",
  },
  {
    label: '"<selector>" should be checked',
    apply: '"#remember" should be checked',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert a checkbox or radio control is checked.",
  },
  {
    label: '"<selector>" should not be checked',
    apply: '"#remember" should not be checked',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert a checkbox or radio control is unchecked.",
  },
  {
    label: '"<selector>" should be enabled',
    apply: '"button[type=submit]" should be enabled',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert a control is enabled and interactive.",
  },
  {
    label: '"<selector>" should be disabled',
    apply: '"button[type=submit]" should be disabled',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert a control is disabled.",
  },
  {
    label: '"<selector>" should be focused',
    apply: '"#email" should be focused',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert an element currently holds keyboard focus.",
  },
  {
    label: '"<selector>" should not be focused',
    apply: '"#email" should not be focused',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert an element does not hold keyboard focus.",
  },
  {
    label: '"<selector>" should be editable',
    apply: '"#bio" should be editable',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert an input or textarea is editable.",
  },
  {
    label: '"<selector>" should not be editable',
    apply: '"#readonly-field" should not be editable',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert an input or textarea is not editable.",
  },
  {
    label: '"<selector>" should be in viewport',
    apply: '"#hero" should be in viewport',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert an element intersects the visible viewport.",
  },
  {
    label: '"<selector>" should be attached',
    apply: '"#portal" should be attached',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert an element is attached to the DOM.",
  },
  {
    label: '"<selector>" should have CSS "<property>" with value "<value>"',
    apply: '"h1" should have CSS "display" with value "block"',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert a computed CSS property equals the expected value.",
  },
  {
    label: '"<selector>" should have role "<role>"',
    apply: '"#banner" should have role "alert"',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert an element's ARIA role.",
  },
  {
    label: '"<selector>" should have accessible name "<name>"',
    apply: '"button.close" should have accessible name "Close"',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert an element's computed accessible name.",
  },
  {
    label: '"<selector>" should have accessible description "<description>"',
    apply: '"#password" should have accessible description "At least 8 characters"',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert an element's computed accessible description.",
  },
  {
    label: '"<selector>" should have id "<id>"',
    apply: '"main > section" should have id "overview"',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert an element has the expected DOM id.",
  },
  {
    label: 'there should be <count> "<selector>" elements',
    apply: 'there should be 3 ".product-card" elements',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert the exact number of matching elements on the page.",
  },
  {
    label: 'the page title should be "<title>"',
    apply: 'the page title should be "Example Domain"',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert the document title equals the expected string.",
  },
  {
    label: 'the page title should not be "<title>"',
    apply: 'the page title should not be "Error"',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert the document title does not equal the given string.",
  },
  {
    label: 'the page title should contain "<text>"',
    apply: 'the page title should contain "Example"',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert the document title contains the expected substring.",
  },
  {
    label: 'the page title should not contain "<text>"',
    apply: 'the page title should not contain "404"',
    module: "assertion",
    category: "assertion",
    detail: "Assertion",
    info: "Assert the document title does not contain the given substring.",
  },

  // API
  {
    label: 'I send a GET request to "<url>"',
    apply: 'I send a GET request to "{{BASE_URL}}/api/health"',
    module: "api",
    category: "action",
    detail: "API",
    info: "Send an HTTP GET request using the BDD HTTP client.",
  },
  {
    label: 'I send a POST request to "<url>"',
    apply: 'I send a POST request to "{{BASE_URL}}/api/items"',
    module: "api",
    category: "action",
    detail: "API",
    info: "Send an HTTP POST request without a body.",
  },
  {
    label: 'I send a POST request to "<url>" with body:',
    apply:
      'I send a POST request to "{{BASE_URL}}/api/items" with body:\n      """\n      {"name": "example"}\n      """',
    module: "api",
    category: "action",
    detail: "API",
    info: "Send an HTTP POST request with a JSON or raw docstring body.",
  },
  {
    label: 'I send a PUT request to "<url>" with body:',
    apply:
      'I send a PUT request to "{{BASE_URL}}/api/items/1" with body:\n      """\n      {"name": "updated"}\n      """',
    module: "api",
    category: "action",
    detail: "API",
    info: "Send an HTTP PUT request with a docstring body.",
  },
  {
    label: 'I send a PATCH request to "<url>" with body:',
    apply:
      'I send a PATCH request to "{{BASE_URL}}/api/items/1" with body:\n      """\n      {"active": true}\n      """',
    module: "api",
    category: "action",
    detail: "API",
    info: "Send an HTTP PATCH request with a docstring body.",
  },
  {
    label: 'I send a DELETE request to "<url>"',
    apply: 'I send a DELETE request to "{{BASE_URL}}/api/items/1"',
    module: "api",
    category: "action",
    detail: "API",
    info: "Send an HTTP DELETE request.",
  },
  {
    label: "the API response status should be <status>",
    apply: "the API response status should be 200",
    module: "api",
    category: "assertion",
    detail: "API",
    info: "Assert the HTTP status code of the last API response.",
  },
  {
    label: "the API response should be successful",
    apply: "the API response should be successful",
    module: "api",
    category: "assertion",
    detail: "API",
    info: "Assert the last API response returned a 2xx status code.",
  },
  {
    label: 'the API response body should contain "<text>"',
    apply: 'the API response body should contain "ok"',
    module: "api",
    category: "assertion",
    detail: "API",
    info: "Assert the last API response body contains a substring.",
  },
  {
    label: 'the API response body should equal "<text>"',
    apply: 'the API response body should equal "ok"',
    module: "api",
    category: "assertion",
    detail: "API",
    info: "Assert the last API response body equals the expected string.",
  },
  {
    label: 'the API response header "<name>" should contain "<value>"',
    apply: 'the API response header "content-type" should contain "application/json"',
    module: "api",
    category: "assertion",
    detail: "API",
    info: "Assert an API response header contains the expected value.",
  },

  // Cookie
  {
    label: 'I set cookie "<name>" to "<value>"',
    apply: 'I set cookie "session" to "abc123"',
    module: "cookie",
    category: "action",
    detail: "Cookie",
    info: "Set a browser cookie for the current page origin.",
  },
  {
    label: 'I delete cookie "<name>"',
    apply: 'I delete cookie "session"',
    module: "cookie",
    category: "action",
    detail: "Cookie",
    info: "Delete a cookie by name from the current browser context.",
  },
  {
    label: "I clear all cookies",
    apply: "I clear all cookies",
    module: "cookie",
    category: "action",
    detail: "Cookie",
    info: "Remove all cookies from the browser context.",
  },
  {
    label: 'cookie "<name>" should exist',
    apply: 'cookie "session" should exist',
    module: "cookie",
    category: "assertion",
    detail: "Cookie",
    info: "Assert that a cookie with the given name exists.",
  },
  {
    label: 'cookie "<name>" should have value "<value>"',
    apply: 'cookie "session" should have value "abc123"',
    module: "cookie",
    category: "assertion",
    detail: "Cookie",
    info: "Assert that a cookie exists and has the expected value.",
  },

  // Dialog
  {
    label: "I accept the dialog",
    apply: "I accept the dialog",
    module: "dialog",
    category: "setup",
    detail: "Dialog",
    info: "Accept the next JavaScript alert, confirm, or prompt dialog.",
  },
  {
    label: "I dismiss the dialog",
    apply: "I dismiss the dialog",
    module: "dialog",
    category: "setup",
    detail: "Dialog",
    info: "Dismiss the next JavaScript confirm or prompt dialog.",
  },
  {
    label: 'I type "<text>" in the dialog',
    apply: 'I type "confirmed" in the dialog',
    module: "dialog",
    category: "setup",
    detail: "Dialog",
    info: "Accept the next JavaScript prompt dialog with the given input text.",
  },
  {
    label: 'I should see dialog with text "<text>"',
    apply: 'I should see dialog with text "Are you sure?"',
    module: "dialog",
    category: "assertion",
    detail: "Dialog",
    info: "Assert that a handled dialog displayed the given message.",
  },
  {
    label: "I should have seen <count> dialogs",
    apply: "I should have seen 1 dialogs",
    module: "dialog",
    category: "assertion",
    detail: "Dialog",
    info: "Assert the total number of JavaScript dialogs seen during the scenario.",
  },

  // Emulation
  {
    label: 'I set timezone to "<timezone>"',
    apply: 'I set timezone to "America/New_York"',
    module: "emulation",
    category: "setup",
    detail: "Emulation",
    info: "Override the browser context IANA timezone.",
  },
  {
    label: 'I set locale to "<locale>"',
    apply: 'I set locale to "en-US"',
    module: "emulation",
    category: "setup",
    detail: "Emulation",
    info: "Override the browser locale (Accept-Language and Intl).",
  },
  {
    label: 'I emulate color scheme "<scheme>"',
    apply: 'I emulate color scheme "dark"',
    module: "emulation",
    category: "setup",
    detail: "Emulation",
    info: 'Emulate prefers-color-scheme ("dark", "light", or "no-preference").',
  },
  {
    label: 'I set user agent to "<userAgent>"',
    apply: 'I set user agent to "Mozilla/5.0"',
    module: "emulation",
    category: "setup",
    detail: "Emulation",
    info: "Override the browser User-Agent header and navigator.userAgent.",
  },
  {
    label: "I set viewport to <width>x<height>",
    apply: "I set viewport to 1280x720",
    module: "emulation",
    category: "setup",
    detail: "Emulation",
    info: "Resize the page viewport to exact pixel dimensions.",
  },
  {
    label: "I set geolocation to <lat>,<lng>",
    apply: "I set geolocation to 37.7749,-122.4194",
    module: "emulation",
    category: "setup",
    detail: "Emulation",
    info: "Override the browser geolocation coordinates.",
  },

  // File
  {
    label: 'I attach file "<path>" to "<selector>"',
    apply: 'I attach file "sample.pdf" to "input[type=file]"',
    module: "file",
    category: "action",
    detail: "File",
    info: "Attach a single file to a file input element.",
  },
  {
    label: 'I attach files to "<selector>"',
    apply: 'I attach files to "input[type=file]"',
    module: "file",
    category: "action",
    detail: "File",
    info: "Attach multiple files from a Gherkin data table to a file input.",
  },

  // Frame
  {
    label: 'I switch to frame "<selector>"',
    apply: 'I switch to frame "iframe#checkout"',
    module: "frame",
    category: "action",
    detail: "Frame",
    info: "Scope subsequent element interactions and assertions to an iframe.",
  },
  {
    label: "I switch to main frame",
    apply: "I switch to main frame",
    module: "frame",
    category: "action",
    detail: "Frame",
    info: "Return targeting to the top-level document frame.",
  },
  {
    label: "I should see <count> frames",
    apply: "I should see 2 frames",
    module: "frame",
    category: "assertion",
    detail: "Frame",
    info: "Assert the number of frames attached to the page.",
  },
  {
    label: 'the frame "<selector>" should exist',
    apply: 'the frame "iframe#checkout" should exist',
    module: "frame",
    category: "assertion",
    detail: "Frame",
    info: "Assert that a matching iframe exists on the page.",
  },
  {
    label: 'I evaluate "<expression>" in the active frame',
    apply: 'I evaluate "document.title" in the active frame',
    module: "frame",
    category: "action",
    detail: "Frame",
    info: "Execute a JavaScript expression inside the currently active frame.",
  },
  {
    label: 'I evaluate "<expression>" in the active frame and expect "<value>"',
    apply: 'I evaluate "document.title" in the active frame and expect "Checkout"',
    module: "frame",
    category: "assertion",
    detail: "Frame",
    info: "Evaluate JavaScript in the active frame and assert the stringified result.",
  },

  // JavaScript
  {
    label: 'I evaluate "<expression>"',
    apply: 'I evaluate "window.scrollTo(0, 0)"',
    module: "javascript",
    category: "action",
    detail: "JavaScript",
    info: "Execute a JavaScript expression in the page context.",
  },
  {
    label: 'I store the result of "<expression>" as "<name>"',
    apply: 'I store the result of "document.title" as "pageTitle"',
    module: "javascript",
    category: "action",
    detail: "JavaScript",
    info: "Evaluate a JavaScript expression and save its result in a scenario variable.",
  },
  {
    label: 'I evaluate "<expression>" and expect "<value>"',
    apply: 'I evaluate "1 + 1" and expect "2"',
    module: "javascript",
    category: "assertion",
    detail: "JavaScript",
    info: "Evaluate a JavaScript expression and assert its stringified result.",
  },

  // Mouse
  {
    label: "I click at position <x>,<y>",
    apply: "I click at position 200,150",
    module: "mouse",
    category: "action",
    detail: "Mouse",
    info: "Click at absolute viewport coordinates (x, y).",
  },
  {
    label: "I move mouse to <x>,<y>",
    apply: "I move mouse to 200,150",
    module: "mouse",
    category: "action",
    detail: "Mouse",
    info: "Move the mouse pointer to viewport coordinates (x, y).",
  },
  {
    label: "I scroll mouse wheel down <delta>",
    apply: "I scroll mouse wheel down 300",
    module: "mouse",
    category: "action",
    detail: "Mouse",
    info: "Dispatch a downward mouse wheel scroll by delta pixels.",
  },
  {
    label: "I scroll mouse wheel up <delta>",
    apply: "I scroll mouse wheel up 300",
    module: "mouse",
    category: "action",
    detail: "Mouse",
    info: "Dispatch an upward mouse wheel scroll by delta pixels.",
  },
  {
    label: "I drag from <x1>,<y1> to <x2>,<y2>",
    apply: "I drag from 100,100 to 300,200",
    module: "mouse",
    category: "action",
    detail: "Mouse",
    info: "Press at (x1, y1), drag to (x2, y2), and release.",
  },

  // Network
  {
    label: 'I mock requests to "<pattern>" with status <status> and body "<body>"',
    apply: 'I mock requests to "**/api/status" with status 200 and body "ok"',
    module: "network",
    category: "setup",
    detail: "Network",
    info: "Intercept matching requests and fulfill with an HTTP status and text body.",
  },
  {
    label: 'I mock requests to "<pattern>" with JSON "<json>"',
    apply: 'I mock requests to "**/api/user" with JSON "{\\"name\\":\\"Alice\\"}"',
    module: "network",
    category: "setup",
    detail: "Network",
    info: "Intercept matching requests and fulfill with a JSON response.",
  },
  {
    label: 'I mock requests to "<pattern>" with fixture "<path>"',
    apply: 'I mock requests to "**/api/products" with fixture "fixtures/products.json"',
    module: "network",
    category: "setup",
    detail: "Network",
    info: "Intercept matching requests and fulfill from a fixture file.",
  },
  {
    label: 'I mock requests to "<pattern>" with fixture "<path>" and status <status>',
    apply: 'I mock requests to "**/api/products" with fixture "fixtures/error.json" and status 500',
    module: "network",
    category: "setup",
    detail: "Network",
    info: "Intercept matching requests and fulfill from a fixture file with a custom status.",
  },
  {
    label: 'I block requests to "<pattern>"',
    apply: 'I block requests to "**/analytics/**"',
    module: "network",
    category: "setup",
    detail: "Network",
    info: "Abort network requests matching the URL pattern.",
  },
  {
    label: 'I intercept requests to "<pattern>"',
    apply: 'I intercept requests to "**/api/orders"',
    module: "network",
    category: "setup",
    detail: "Network",
    info: "Record matching requests while allowing them to continue to the network.",
  },
  {
    label: 'I remove route for "<pattern>"',
    apply: 'I remove route for "**/api/orders"',
    module: "network",
    category: "action",
    detail: "Network",
    info: "Remove a previously registered network route handler.",
  },
  {
    label: 'a request to "<pattern>" should have been made',
    apply: 'a request to "/api/orders" should have been made',
    module: "network",
    category: "assertion",
    detail: "Network",
    info: "Assert that at least one matching network request occurred.",
  },
  {
    label: '<count> requests to "<pattern>" should have been made',
    apply: '1 requests to "/api/orders" should have been made',
    module: "network",
    category: "assertion",
    detail: "Network",
    info: "Assert an exact count of matching network requests.",
  },
  {
    label: 'I fetch "<url>"',
    apply: 'I fetch "{{BASE_URL}}/api/health"',
    module: "network",
    category: "action",
    detail: "Network",
    info: "Fetch a URL inside the page context and store the response.",
  },
  {
    label: "the response status should be <status>",
    apply: "the response status should be 200",
    module: "network",
    category: "assertion",
    detail: "Network",
    info: "Assert the HTTP status code of the last navigation or fetch response.",
  },
  {
    label: 'the response body should contain "<text>"',
    apply: 'the response body should contain "ok"',
    module: "network",
    category: "assertion",
    detail: "Network",
    info: "Assert the last fetched response body contains a substring.",
  },
  {
    label: 'the response body should equal "<text>"',
    apply: 'the response body should equal "ok"',
    module: "network",
    category: "assertion",
    detail: "Network",
    info: "Assert the last fetched response body equals the expected string.",
  },
  {
    label: 'the response header "<name>" should contain "<value>"',
    apply: 'the response header "content-type" should contain "application/json"',
    module: "network",
    category: "assertion",
    detail: "Network",
    info: "Assert a header on the last fetched response contains a value.",
  },

  // Screenshot
  {
    label: "I take a screenshot",
    apply: "I take a screenshot",
    module: "screenshot",
    category: "action",
    detail: "Screenshot",
    info: "Capture a viewport screenshot and attach it to the scenario report.",
  },
  {
    label: "I take a full page screenshot",
    apply: "I take a full page screenshot",
    module: "screenshot",
    category: "action",
    detail: "Screenshot",
    info: "Capture a full-page scrollable screenshot.",
  },
  {
    label: 'I take a screenshot of "<selector>"',
    apply: 'I take a screenshot of "#checkout-summary"',
    module: "screenshot",
    category: "action",
    detail: "Screenshot",
    info: "Capture a screenshot cropped to a specific element.",
  },
  {
    label: "I take a snapshot",
    apply: "I take a snapshot",
    module: "screenshot",
    category: "action",
    detail: "Screenshot",
    info: "Capture an accessibility tree snapshot of the current page.",
  },

  // Storage
  {
    label: 'I set local storage "<key>" to "<value>"',
    apply: 'I set local storage "theme" to "dark"',
    module: "storage",
    category: "action",
    detail: "Storage",
    info: "Set a key/value entry in window.localStorage.",
  },
  {
    label: 'I remove local storage "<key>"',
    apply: 'I remove local storage "theme"',
    module: "storage",
    category: "action",
    detail: "Storage",
    info: "Remove a key from window.localStorage.",
  },
  {
    label: "I clear local storage",
    apply: "I clear local storage",
    module: "storage",
    category: "action",
    detail: "Storage",
    info: "Clear all entries from window.localStorage.",
  },
  {
    label: 'I set session storage "<key>" to "<value>"',
    apply: 'I set session storage "token" to "xyz"',
    module: "storage",
    category: "action",
    detail: "Storage",
    info: "Set a key/value entry in window.sessionStorage.",
  },
  {
    label: 'I remove session storage "<key>"',
    apply: 'I remove session storage "token"',
    module: "storage",
    category: "action",
    detail: "Storage",
    info: "Remove a key from window.sessionStorage.",
  },
  {
    label: "I clear session storage",
    apply: "I clear session storage",
    module: "storage",
    category: "action",
    detail: "Storage",
    info: "Clear all entries from window.sessionStorage.",
  },
  {
    label: 'local storage "<key>" should equal "<value>"',
    apply: 'local storage "theme" should equal "dark"',
    module: "storage",
    category: "assertion",
    detail: "Storage",
    info: "Assert a localStorage key equals the expected string.",
  },
  {
    label: 'session storage "<key>" should equal "<value>"',
    apply: 'session storage "token" should equal "xyz"',
    module: "storage",
    category: "assertion",
    detail: "Storage",
    info: "Assert a sessionStorage key equals the expected string.",
  },
  {
    label: 'I save the storage state to "<path>"',
    apply: 'I save the storage state to "auth.json"',
    module: "storage",
    category: "action",
    detail: "Storage",
    info: "Save cookies and web storage state to a JSON file.",
  },
  {
    label: 'I load the storage state from "<path>"',
    apply: 'I load the storage state from "auth.json"',
    module: "storage",
    category: "setup",
    detail: "Storage",
    info: "Restore cookies and web storage state from a JSON file.",
  },

  // Variable
  {
    label: 'I set variable "<name>" to "<value>"',
    apply: 'I set variable "username" to "Alice"',
    module: "variable",
    category: "action",
    detail: "Variable",
    info: "Set a scenario variable that can be referenced in later steps.",
  },
  {
    label: 'I store the text of "<selector>" as "<name>"',
    apply: 'I store the text of "#order-id" as "orderId"',
    module: "variable",
    category: "action",
    detail: "Variable",
    info: "Read an element's text content and store it in a scenario variable.",
  },
  {
    label: 'I store the value of "<selector>" as "<name>"',
    apply: 'I store the value of "#coupon" as "couponCode"',
    module: "variable",
    category: "action",
    detail: "Variable",
    info: "Read an input element's value and store it in a scenario variable.",
  },
  {
    label: 'variable "<name>" should equal "<value>"',
    apply: 'variable "username" should equal "Alice"',
    module: "variable",
    category: "assertion",
    detail: "Variable",
    info: "Assert a scenario variable equals the expected value.",
  },

  // Window
  {
    label: "I open a new tab",
    apply: "I open a new tab",
    module: "window",
    category: "action",
    detail: "Window",
    info: "Open and focus a new browser tab in the current context.",
  },
  {
    label: "I switch to tab <index>",
    apply: "I switch to tab 1",
    module: "window",
    category: "action",
    detail: "Window",
    info: "Switch focus to another browser tab by 0-based index.",
  },
  {
    label: "I close the current tab",
    apply: "I close the current tab",
    module: "window",
    category: "action",
    detail: "Window",
    info: "Close the currently active browser tab.",
  },
  {
    label: "I should see <count> tabs",
    apply: "I should see 2 tabs",
    module: "window",
    category: "assertion",
    detail: "Window",
    info: "Assert the number of open tabs in the browser context.",
  },
  {
    label: "I bring tab to front",
    apply: "I bring tab to front",
    module: "window",
    category: "action",
    detail: "Window",
    info: "Activate and bring the current tab to the foreground.",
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
      return category === "navigation" || category === "setup" ? 3 : category === "action" ? 1 : 0;
    case "When":
      return category === "action"
        ? 3
        : category === "wait"
          ? 2
          : category === "navigation" || category === "setup"
            ? 1
            : 0;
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
