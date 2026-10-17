# Run pages, before and after

The run detail page for each check kind, captured full length with
ferridriver at 1440x900 and 390x844 in light and dark: `before/` on the page
as it was at 67ba19a, `after/` on the page `run-detail.md` describes. File
names are `<kind>-<status>--<desktop|mobile>-<light|dark>.webp`.

The runs are real ones from the demo organization, not the same run twice:
an after capture needs a run recorded by the new runner. The browser check
is a checkout flow on saucedemo.com that was edited to expect text the
confirmation page does not show; the HTTP check reads a public API with a
response time limit it sometimes misses. `after/` adds a passing browser
run, which the old page had nothing to show for.
