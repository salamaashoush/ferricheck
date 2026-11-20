---
summary: Passkeys, authenticator codes and recovery codes, and requiring a second factor for an organization.
---

People who sign in with a password, GitHub or Google can add an
authenticator app under their account settings. Turning it on asks for the
password, signs out every other session and shows ten single-use recovery
codes. Sign-in then asks for a code after the password; a code works once.

## Passkeys

A passkey is a key your device keeps (Touch ID, Windows Hello, a phone, a
security key, a password manager) that unlocks with your fingerprint, face
or PIN. Add one under Account, Security, giving the password as for an
authenticator; name each one after where it lives, and remove any you no
longer use. Every passkey asks the device to verify you, so it is both
factors at once:

- **Sign in with a passkey** on the sign-in page needs no address: the
  device offers the passkeys it holds for ferricheck.
- After a password, a passkey answers the second-factor step instead of a
  code.
- Registering one, or signing in with one, counts as a second factor
  presented in that session.

An organization's single sign-on still applies: an address in a domain
that requires its identity provider is refused a passkey sign-in, as it is
refused a password.

## Requiring a second factor

An organization can require two-factor authentication: members without a
second factor presented in their session are refused (code
`mfa_required`) until they present one, except in sessions from the
organization's own identity provider, which asks for its own factors. A
passkey or an authenticator code meets it. Only someone who has presented
a second factor can require it. While an organization you belong to
requires it, your last second factor, an authenticator app or a passkey,
cannot be removed.

Removing a passkey takes what turning off the authenticator app does: one
of your passkeys verifying you on its device, a current code from the app,
or a recovery code. Your session alone is not enough.
