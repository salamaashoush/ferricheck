---
summary: Links that open a run, a suite run, an incident or a session's recording for someone outside the organization.
---

A share link opens one run, suite run, incident or ended session's recording for someone outside the organization: a vendor whose API failed, a customer who asked what happened, a contractor fixing a test. It opens without signing in, read only, and shows what the project's own page shows of that object, with secrets redacted exactly as they are there. Nothing else of the project is reachable from it: not the check, not other runs, not the project's lists. A shared suite run shows its tests and, under **Visual**, its screenshots beside their baselines and diffs, to look at but not to approve or reject.

**Share** on a run's, a suite run's, an incident's or an ended session's page makes one; choose how many days it opens for, up to your plan's longest (7 days on Free, 30 on Pro, 90 on Team, 365 on Enterprise). The link is shown once, when it is made. A session is shared once it has ended, as its recording.

The link lives at `/shared/{token}` on your ferricheck address. The token is random, and only its SHA-256 hash is stored, so a link cannot be recovered from ferricheck later; make a new one instead. Opening it sets a cookie for that link alone, which the object's own read routes accept and every other route ignores, so the page reads the same data the signed-in page does through the same checks.

**Project settings, Share links** lists the project's links: what each shares, its status (active, expired or revoked), who made it, when it was last opened and when it expires. **Revoke** stops a link opening at once, for everyone it was sent to; a page already open stops reading too. The audit log records `share_link.created`, `share_link.opened` (at most once an hour per link) and `share_link.revoked`.

Making and revoking links takes `share_links.manage` in the project, which members and admins hold, or an API key with `checks:write`. The same works from the CLI (`ferricheck share create run <id> --days 3`, `ferricheck share list`, `ferricheck share revoke <id>`), the API (`/api/v1/orgs/{org}/projects/{project}/share-links`) and the MCP tools `create_share_link`, `list_share_links` and `revoke_share_link`.
