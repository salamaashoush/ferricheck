---
summary: Maintenance windows that hold alerts during planned work, once or on a schedule, and announce it on status pages.
---

A maintenance window covers planned work. Runs during it still happen and are kept, marked as in maintenance, and the alerts they would raise are held until the window ends, then sent if the incident is still open.

## Windows

A window starts and ends at times in a time zone you name, once or repeating daily or weekly. A project's window covers all of its checks, the checks carrying a tag, or the checks it names; the organization's admins can make windows that cover every project, by tag.

## Announcing work

A window can be announced on a status page: its next occurrence shows on the page with what it takes down, and subscribers are told before it starts.

## From code

A `ferricheck.toml` declares a project's windows under `[[maintenance]]`, each with a key; a deploy creates, updates and removes them by key. See the [ferricheck.toml reference](/docs/reference/ferricheck-toml).
