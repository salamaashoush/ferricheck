---
summary: Authenticator codes and recovery codes, and requiring them for an organization.
---

People who sign in with a password, GitHub or Google can add an
authenticator app under their account settings. Turning it on asks for the
password, signs out every other session and shows ten single-use recovery
codes. Sign-in then asks for a code after the password; a code works once.
An organization can require two-factor authentication: members without it
are refused (code `mfa_required`) until they turn it on, except in sessions
from the organization's own identity provider, which asks for its own
factors. Only someone who has two-factor authentication can require it.
