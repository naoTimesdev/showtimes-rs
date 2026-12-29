# 07 - UI backlog

Features of the legacy React UI (`../naoTimesUI`) against the Nuxt UI (`../naoTimesUIV3`).

| Feature | V3 | Plan |
|---|---|---|
| Discord login | Yes | |
| Email/password login, registration, reset, passkeys | Yes | |
| Public embed | Yes, from the API | |
| Server picker | Yes | |
| Project list, search, status filter | Yes | |
| Project detail, staff, episode progress, release | Yes | |
| Profile, connect Discord, merge accounts | Yes | |
| Register a new server | Yes, chosen from the Discord servers that you own | |
| Set or remove a delay | Yes | |
| Pause or archive a project | Yes | |
| Change the staff and their roles | Yes, also right after adding a project. Roles can be renamed | |
| Add, edit or delete a project | Yes | |
| Add, name, remove or reschedule episodes, update them from Anilist | Yes | |
| Titles of episodes in the messages of the bot | Yes | |
| Change many episodes at once | Yes, on the page of a project. The bot announces it in one message | |
| Confirm a release, and give it a link | Yes, the bot announces the link | |
| Make a change without an announcement | Yes, on the page of a project | |
| Collaboration: invite, accept, cancel, leave | Yes | |
| FansubRSS list, editor, template preview | Yes, the preview shows the Markdown, emoji and times of Discord | |
| Server settings: name, picture, Discord server, announcement channel, delete | Yes | |
| Members of a server, their rights, leaving, passing it on | Yes, in the server settings | |
| Own name and picture, delete the account | Yes | |
| Find, rename and delete users, for admins | Yes | |
| See who changed what | Yes, in the log of a server for its admins, and in the one of everything for admins of Showtimes. The legacy UI has none | |
| API keys: create, see, delete | Yes, on the account page. The legacy UI has none | |
| Embed code generator | Yes, in the server settings | |
| Project counts of a server | Yes, in the server settings | |
| All servers, and their premium time, for admins | Yes | |
| Languages: en, id, jp, jv, ms, ms_Arab, su | Yes, all of it | A native speaker should read ja, jv, ms, ms_Arab and su |
| Create the Discord role of a project, and remove it with the project | Yes, the API creates it and the bot removes it | |
| Choose a Discord channel by name | Yes, needs `bot_token` in the config of the API. Without it people type the ID | |
| Announce that a project was dropped | Yes, by the bot | |
| Progress for other websites, `/api/showtimes/status/<id>` | Yes, in the same form. Takes a Discord or naoTimes ID | |
| About page, 404 and 500 pages | Yes | |
| Live preview of the embed while choosing its color and language | Yes, in the server settings | |
| Color picker for the embeds of a feed | Yes, or typed | |
| All collaborations of a server in one place | Yes, a page for its managers. Leaving one is on the page of the project | |
| See the newest entry of a feed before adding it | Yes, as soon as its address is filled in | |
| Statistics as cards on the front page | Yes, of the chosen server or all of them | |
| Banner for news, like a new feature | Yes, with a page for all of them, where admins write them | |
| Changelog, and the version in the menu | Yes, from `CHANGELOG.md` of the UI, only in Indonesian | |
| RSS preview in the dark and the compact mode of Discord | No | Optional |
| Trakteer button | Only a link on the about page | Optional |
| Link to the guide for the embed | Yes, next to the code | |
| Search for a member of the Discord server when adding a person | Yes, needs `bot_token` in the config of the API. Without it, and for people who are not in there, their ID works | |

Left out on purpose:

- One password for a server: everyone has their own account now.
- Collaboration codes: servers are searched and invited by name.
