# 09 - Accounts and login

The agreed design. Built in phase 2.

## Connecting Discord to a signed-in account

| That Discord ID is... | Result |
|---|---|
| Unknown | Attached to the account |
| A placeholder: imported or added by the bot, never logged in | Merged automatically. Their servers, roles and projects appear at once |
| A real account that only uses Discord | Shows what will be merged, merges after confirmation |
| An account with its own email and password | Refused. Sign in there and disconnect Discord first |
| Already on this account | Tokens refreshed |

An account that already has a different Discord must disconnect it first.

## Signing in with Discord

- A known Discord ID signs in, and activates a placeholder.
- A new one whose email matches a **verified** account is asked to sign in with the password and connect. Matching emails
  never link accounts by themselves: that would allow account takeovers.
- An unverified match is ignored, so nobody can reserve someone else's address.

## Merging

One transaction. The signed-in account stays. It receives memberships (higher privilege wins, project lists combined),
role assignments, API keys and the higher account kind. The other user is deleted and its sessions end. Old events keep
the old ID, and a `UserMerged` event records the mapping.

## Rules

- The OAuth `state` is tied to the signed-in user, so nobody can attach their Discord to another person's account.
- Discord can be disconnected only once an email and password are set.
- Passwords: Argon2id, 10 to 128 characters. An unknown email and a wrong password give the same error and take the same
  time. Attempts are limited per IP and per email. Changing or resetting a password ends the other sessions.
- Email is optional (SMTP). Without it, registration and login work, but addresses stay unverified and a forgotten
  password can only be replaced after signing in with Discord.

## Legacy passwords

Not imported. They are stored in plain text, belong to a server instead of a person, and have no email. Those users sign
in with Discord, where their imported data is waiting, or register and connect Discord.
