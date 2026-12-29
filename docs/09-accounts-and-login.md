# 09 - Accounts and login

How it works. The code is in `showtimes_gql/mutations/src/accounts.rs`, and every row below has a test.

## People who never sign up

Someone can work on projects without an account of their own, through the bot:

1. The bot or the UI calls `ensureDiscordUser` when an admin gives them a role. That creates a placeholder: a user with a Discord ID
   that never logged in (`registered` is `false`).
2. For their commands the bot sends the master key with `X-Orchestrator: Discord <ID>`. The request then has exactly the
   permissions of the placeholder: marking their own role as done, and releasing as the QC. As a member of the server they
   can do more, like everyone else.
3. This can stay like that forever. If they log in with Discord one day, the placeholder becomes their account. If they
   register with an email and connect Discord, it is merged into that account.

## Connecting Discord to a signed-in account

| That Discord ID is... | Result |
|---|---|
| Unknown | Attached to the account |
| A placeholder: imported or added by the bot, never logged in | Merged automatically. Their servers, roles and projects appear at once |
| A real account that only uses Discord | Shows what will be merged, merges after confirmation |
| An account with its own password | Refused. Sign in there and disconnect Discord first |
| Already on this account | Tokens refreshed |

An account that already has a different Discord must disconnect it first.

What we ask Discord for is in `SCOPES` in `showtimes_session/src/oauth2/discord.rs`, and what the user allowed is saved with
the account. After adding a scope, everyone is asked to connect again. Until then only what needs that scope fails.

## Signing in with Discord

- A known Discord ID signs in, and activates a placeholder.
- **The email of Discord is used if the account has none**, and counts as verified. Discord has to have verified it, and
  no other account may have it. An address that is there already is never replaced.
- A new one whose email matches a **verified** account with a password is asked to sign in with that and connect.
  Matching emails never link accounts by themselves: that would allow account takeovers.
- If the matching account has no password, the new one gets its own account, without the email.
- An unverified match is ignored, so having someone else's address on an account does not keep them from signing in.

## Merging

One transaction. The signed-in account stays. It receives memberships (higher privilege wins, project lists combined),
role assignments, API keys and the higher account kind. The other user is deleted and its sessions end. Old events keep
the old ID, and a `UserMerged` event records the mapping.

## Passkeys

- Anyone who can log in can add passkeys, up to 20. If the account has a password, adding one asks for it, so that someone
  who only took over a session cannot stay.
- New accounts can also be created directly with a passkey (`startPasskeySignup` / `finishPasskeySignup`), with an
  optional email address and locale.
- Logging in needs no name or email: the device knows which account it is for.
- Removing the last passkey is refused when the account has neither a password nor Discord connected, so nobody gets
  locked out by accident.
- They only work on the domain of `ui_url`. **Decide on the final domain before people add passkeys**: changing it makes
  all of them useless. Staging has its own domain, so passkeys from there do not work in production.
- Every kind of passkey is allowed: the device itself, a phone through a QR code, a password manager or a security key.
  It has to check who the user is (fingerprint, face or PIN) and remember the account.
- The kinds of keys, in the order the server prefers: ML-DSA-87, 65 and 44 (safe from quantum computers), ES512, ES384,
  Ed25519, ES256. A device takes the first one it has, which is mostly ES256 today.
- **No RSA**: devices make RSA keys with 2048 bits, and a site cannot ask for more. NIST ends those after 2030
  ([IR 8547](https://csrc.nist.gov/pubs/ir/8547)). The price: older versions of Windows Hello have nothing else, so
  people there need a phone, password manager or security key.
- By the same document ES256 and Ed25519 end after 2030 too. Remove them from `ALGORITHMS` in
  `showtimes_session/src/passkey.rs` once enough devices have ML-DSA. People then have to add a new passkey.
- A merge moves them to the account that stays.

## Sessions of the UI

- A login sets two cookies, for the session and for the token that renews it (90 days). They are `HttpOnly`, so a script
  that gets into a page cannot steal them, and the UI never sees a token.
- Browsers send cookies along with requests that other sites make. So they are `SameSite=Strict`, and the server only
  reads them if the `Origin` is exactly `ui_url`. That also refuses other subdomains.
- With HTTPS they are `Secure` and have the `__Host-` prefix, so no other subdomain can replace them.
- The API has to be on the same domain as the UI, or on a subdomain of it. `localhost` and `127.0.0.1` are different.
- Logging out ends the session and the token that renews it.
- A script in a page can still act as the user while the page is open. Cookies only keep it from taking the login away.
- WebSockets do not accept the cookies, because the UI has no subscriptions.

## Rules

- The OAuth `state` is tied to the signed-in user, so nobody can attach their Discord to another person's account.
- Discord can be disconnected only once an email and password are set, or a passkey is added.
- Passwords: Argon2id, 10 to 128 characters. An unknown email and a wrong password give the same error and take the same
  time. Attempts are limited per IP and per email. Changing or resetting a password ends the other sessions.
- Attempts within 15 minutes: 10 for each email and 50 for each IP to log in, 10 registrations for each IP. **Behind a
  reverse proxy set `trusted_proxy = true`**, otherwise everyone counts as the same IP.
- With `[turnstile]` in the config, creating an account (not through Discord) and asking for a password reset need a
  token of Cloudflare Turnstile. If Cloudflare cannot be reached, they are refused: otherwise a bot only has to wait for
  that. Logging in never needs it.
- A password can be reset with an unverified address only if the account has no Discord, passkeys or API keys. Otherwise someone
  could register with the address of another person, connect their own Discord, and wait.
- An address that is on an account cannot be registered again, also when it is not verified. An admin has to help then.
- An account can be deleted by its user, with the password if there is one, and by an admin. Its memberships, roles and
  ways to log in are gone with it, old events keep the ID. Whoever owns a server has to pass it on or delete it first.
- Email is optional (SMTP). Without it, registration and login work, but addresses stay unverified and a forgotten
  password can only be replaced after signing in with Discord.

## Legacy passwords

Not imported. They are stored in plain text, belong to a server instead of a person, and have no email. Those users sign
in with Discord, where their imported data is waiting, or register and connect Discord.
