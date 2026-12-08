---
summary: Every key of the file ferricheck deploy and ferricheck test read, generated from the deploy API's own schema.
---

A `ferricheck.toml` beside your code declares a project's checks, `[[slo]]` objectives, values, alert routes and maintenance windows. `ferricheck test` runs the checks it declares once without saving them; `ferricheck deploy` makes the project match it.

```toml
project = "{% var "project" /%}"

[[check]]
key = "home"
name = "Home page"
kind = "http"
intervalSeconds = 300
config = { url = "https://example.com/" }
```

A check's `key` is its identity across deploys: change its name freely, but a new key is a new check. A deploy removes the project's keyed checks the file no longer declares unless it runs with `--no-prune`; `ferricheck deploy --dry-run` shows what would change.
