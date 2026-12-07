---
summary: Unified multi-category page audits covering performance, accessibility, best practices, SEO, and security with score and Web Vitals budgets.
---

An **Audit** check loads a page in a real browser and runs a unified Lighthouse-style evaluation in a single pass. Instead of maintaining separate performance, accessibility, and header checks for the same landing page, one audit check tracks all five category scores alongside Core Web Vitals and security headers.

Open {% app path="/[org]/[project]/checks/new" %}New check{% /app %} and pick **Audit** to create one.

## Categories and presets

Choose a **Mobile** or **Desktop** preset (with optional device or custom viewport overrides) and select any combination of categories:

| Category       | What it evaluates                                                              |
| -------------- | ------------------------------------------------------------------------------ |
| Performance    | Core Web Vitals (LCP, FCP, CLS, TBT) and simulated/observed performance score. |
| Accessibility  | Automated axe-core and DOM accessibility checks grouped by impact.             |
| Best practices | Modern browser health checks, console errors, and deprecated APIs.             |
| SEO            | Document metadata, crawlability, and mobile friendliness.                      |
| Security       | Transport security and HTTP response hardening headers.                        |

Leaving all category checkboxes unticked runs every category.

## Score, Web Vitals, and guardrail budgets

Every budget field is optional. Blank fields record measurements and trend history without failing the check:

- **Minimum category scores (0–100)**: fail when any chosen category drops below its floor (`performance`, `accessibility`, `bestPractices`, `seo`, `security`).
- **Web Vitals budgets**: cap `lcpMs`, `fcpMs`, `cls`, and `tbtMs`.
- **Accessibility guardrails**: cap `maxCriticalA11y` and `maxSeriousA11y` violation counts.
- **Required security headers**: comma-separated Lighthouse audit IDs or HTTP header names (for example `csp-xss`, `has-hsts`, `strict-transport-security`) that must pass.

## Diagnostics and headers

Under **Diagnostics, browser & headers**, you can opt into deeper instrumentation and request customization:

- **JS & CSS coverage**: collects V8 and Blink unused-code insights on each run.
- **CSS selector stats**: collects Blink selector matching diagnostics to spot expensive style recalculations.
- **Extra HTTP headers**: attach custom headers (including `{{NAME}}` project variables and secrets) to authenticate or tag audit traffic.
