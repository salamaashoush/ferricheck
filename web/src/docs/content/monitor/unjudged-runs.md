---
summary: Why a run can be neither passed nor failed, and what happens to it.
---

A run that ends in `error` because of ferricheck itself (a runner that
stopped responding, a job that could not be prepared, ferridriver unable to
start, no runner at the location able to run it) is shown as not judged. It is retried at once from another of the
check's locations when one has a runner online, and never opens or holds an
incident, notifies anyone, or counts against uptime. A script that does not
compile or defines no tests is the check's own error and counts like a
failure. A scheduled run no runner started within its interval is
recorded the same way, as not run, and is not retried. `ferricheck_platform_errors_total`
counts the first kind; a rising rate points at a runner or location to look
after. A run that was never sent because a name its check reads has no
value (cause `configuration`) is not judged either, and is not retried
elsewhere, since every location would read the same.
