# Signing in

Invariant always knows who is asking. People sign in; programs hold access tokens. There is no way
around either, on a developer's machine neither.

## People

| How somebody gets an account | What happens |
|---|---|
| **First start** | The server log shows a setup link. It creates the administrator and stops working for good once an administrator has a password or has signed in |
| **Invitation** | An administrator enters an address and rights under Settings, Access, and sends the link. It works once, for 7 days |
| **Sign-up** | Anyone can ask for an account on the sign-in page. It can do nothing until an administrator lets them in |
| **Single sign-on** | People who were invited, or asked, sign in through [your provider](development.md#single-sign-on) |

Invariant sends no email, so **an address somebody signed up with is not checked**. Let in only people
you know asked. `INVARIANT_SIGN_UP=0` switches signing up off.

For automated installs, `INVARIANT_ADMIN_EMAIL` names the first administrator.

## Passwords

- At least 8 characters. Only the length counts: there are no rules about digits or capitals, and common passwords are accepted too.
- Stored as Argon2id hashes.
- After five wrong ones, each further try for that address has to wait, up to about a minute.
- **Change it** under Settings, Access. Your other browsers and the assistants you approved are signed out.
- **Forgotten:** an administrator makes a new link, which works for a day. If no administrator can sign in, run `invariant account --email you@example.com` on the server.

## Sessions

A sign-in is a cookie that page scripts cannot read (`HttpOnly`, `SameSite=Lax`, over HTTPS also
`Secure` and `__Host-`). The server keeps only a hash of its id. It ends after 14 days without use, on
signing out, with a new password, and at once when the account is removed. Rights are those the
account has now, not those it had at sign-in.

Requests that change something with a session are accepted only from Invariant's own pages.

## Programs

API, MCP and Power BI clients send an access token (`Authorization: Bearer …`, or as the PostgreSQL
password). Administrators issue and revoke them under Settings, Access. Assistants connect through
OAuth, where somebody who is signed in approves them, never with more rights than that person has.

A token with the scope may approve and publish. What it decides is recorded as `process:<name of the
token>`, an assistant as `agent:`, and only somebody who signed in as `human:`.

## HTTPS

The server does not start with a public address that is not `https://`. Without HTTPS, signing in
works only on the machine itself. [`deploy/`](../deploy/compose.yaml) gets a certificate by itself.

## What is recorded

Settings, Access shows administrators who signed in, failed attempts, sign-ups, invitations, changed
rights and passwords, and tokens issued and revoked. The last 10,000 are kept. What was typed into a
failed sign-in is not recorded. Who approved and published what is in the history of the knowledge.

## Where it is

`crates/auth` decides who somebody is and what they may do. Every protocol asks it.

## Not yet

No second factor, no checked email addresses, no roles beside the rights, one workspace per server.
On a public address, consider a VPN or an access proxy in front.
