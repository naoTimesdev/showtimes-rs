"""Make the files for the tests of the importer. Everything in here is made up.

Usage, with the `bson` module of pymongo: python make.py
"""

import json
from datetime import UTC, datetime
from pathlib import Path

import bson  # pyrefly: ignore[missing-import]
from bson import Int64, ObjectId  # pyrefly: ignore[missing-import]

HERE = Path(__file__).parent
ALICE, BOB, CAROL = "100000000000000001", "100000000000000002", "100000000000000003"
GUILD_A, GUILD_B, GUILD_C = "200000000000000129", "200000000000000200", "200000000000000300"
ROLES = ["TL", "TLC", "ENC", "ED", "TM", "TS", "QC"]


def object_id(year: int, end: int) -> ObjectId:
    time = int(datetime(year, 1, 1, tzinfo=UTC).timestamp())
    return ObjectId(f"{time:08x}{end:016x}")


def episode(number, done, roles=(), **other):
    progress = {role: role in roles for role in ROLES}
    return {"episode": number, "is_done": done, "progress": progress, **other}


def project(id, title, status, **other):
    return {
        "id": id,
        "title": title,
        "assignments": {role: {"id": None, "name": None} for role in ROLES},
        "status": status,
        # Nothing answers here
        "poster_data": {"url": f"http://127.0.0.1:1/medium/{id}.jpg", "color": 1234},
        "aliases": [],
        "kolaborasi": [],
        "last_update": 1700000000,
        **other,
    }


frieren = project(
    "154587",
    "Sousou no Frieren",
    [
        episode(1, True, ROLES, airtime=1695997800),
        episode(2, False, ["TL"], airtime=1696602600.5, delay_reason="Sick"),
        # Twice
        episode(2, False, ["TL", "ED"], airtime=1696602600.5, delay_reason="Sick"),
    ],
    mal_id=52991,
    role_id=int(GUILD_C),
    aliases=["Frieren", "葬送のフリーレン"],
    kolaborasi=[GUILD_B, GUILD_C],
    fsdb_data={"id": 12, "ani_id": "34"},
    last_update=1700000000.75,
)
frieren["assignments"] |= {
    "TL": {"id": ALICE, "name": "alice#1234"},
    "ED": {"id": int(BOB), "name": "bob"},
    # Was never in the server
    "QC": {"id": None, "name": "Someone"},
    "custom": [{"key": "kfx", "name": "Karaoke", "person": {"id": CAROL, "name": "carol"}}],
}
for status in frieren["status"]:
    status["progress"]["custom"] = [{"key": "kfx", "name": "Karaoke", "done": True}]

# Old documents do not have all the keys, and numbers from JavaScript have a fraction
movie = {
    "id": 21519.0,
    "title": "Kimi no Na wa.",
    "assignments": {"TL": {"id": "", "name": ""}, "TLC": {"id": "123", "name": None}},
    "status": [{"episode": 1.0, "is_done": False, "progress": {"TL": True}, "airtime": 0}],
    "poster_data": {"url": "http://127.0.0.1:1/large/21519.jpg"},
    "fsdb_data": None,
    "last_update": Int64(1600000000),
}

servers = [
    # The other one has a project
    {"_id": object_id(2022, 7), "id": GUILD_C, "name": "Empty", "serverowner": [], "anime": []},
    {
        "_id": object_id(2020, 1),
        "id": GUILD_A,
        "name": "Fansub A",
        "fsdb_id": 7,
        "serverowner": [ALICE, int(BOB), ALICE],
        "announce_channel": "200000000000000130",
        "anime": [frieren, movie],
        # The second one is for a project that is gone
        "konfirmasi": [
            {"id": "aaaa", "server_id": GUILD_B, "anime_id": "100"},
            {"id": "bbbb", "server_id": GUILD_B, "anime_id": "404"},
        ],
    },
    {
        "_id": object_id(2021, 2),
        "id": Int64(GUILD_B),
        "serverowner": [BOB],
        "announce_channel": None,
        "anime": [
            project(154587, "Sousou no Frieren", [episode(1, False)], kolaborasi=[int(GUILD_A)]),
            project("100", "Another", []),
        ],
        "konfirmasi": [],
    },
    # Does not share it back
    {
        "_id": object_id(2022, 3),
        "id": GUILD_C,
        "name": "Fansub C",
        "serverowner": [],
        "anime": [project("154587", "Sousou no Frieren", [])],
    },
]
admins = [{"_id": object_id(2020, 4), "id": CAROL, "servers": [GUILD_A]}]
logins = [
    {"_id": object_id(2021, 5), "id": GUILD_A, "secret": "not-a-password", "privilege": "server"},
    {
        "_id": object_id(2021, 6),
        "id": CAROL,
        "secret": "",
        "privilege": "owner",
        "user_type": "DISCORD",
        "discord_meta": {
            "id": CAROL,
            "name": "Carol",
            "access_token": "not-a-token",
            "refresh_token": "not-a-token",
            "expires_at": datetime(2024, 1, 1, tzinfo=UTC),
        },
    },
]

for name, documents in {
    "showtimesdatas": servers,
    "showtimesadmin": admins,
    "showtimesuilogin": logins,
}.items():
    (HERE / f"{name}.bson").write_bytes(b"".join(map(bson.encode, documents)))


def archive(*collections) -> bytes:
    """What `mongodump --archive` makes, where the parts of the collections are mixed"""
    end = b"\xff" * 4
    parts = [bson.encode({"version": "0.1"}), bson.encode({"db": "a", "collection": "b"}), end]
    for is_last in (False, True):
        for database, name, documents in collections:
            header = {"db": database, "collection": name, "EOF": is_last, "CRC": Int64(0)}
            parts.append(bson.encode(header))
            parts += [] if is_last else map(bson.encode, documents)
            parts.append(end)
    return 0x8199E26D.to_bytes(4, "little") + b"".join(parts)


(HERE / "all.archive").write_bytes(
    archive(
        # From another program, with a kind of value that the old bot never used
        ("naotimesdb", "ShowtimesUsers", [{"_id": b"binary"}]),
        ("naotimesdb_dev", "showtimesdatas", servers[:1]),
        ("naotimesdb", "showtimesdatas", servers),
        ("naotimesdb", "showtimesadmin", admins),
        ("naotimesdb", "showtimesuilogin", logins),
    )
)

feed = {
    "id": "5111",
    "channel": 200000000000000131,
    "feedUrl": "https://example.com/feed",
    "message": ":newspaper: | Rilisan Baru: **{title}**\\n{link} {author} {comments}",
    "embed": {
        "title": "{title}",
        "description": "{description}",
        "url": "{link}",
        "thumbnail": "{media_thumbnail}",
        "image": None,
        "footer": None,
        "footer_img": None,
        "color": 0x123456,
        "timestamp": True,
    },
    "lastEtag": "etag",
    "lastModified": "",
}
new_feed = {**feed, "id": 5222, "message": None, "embed": {}, "feedUrl": "https://example.com/new"}
broken_feed = {**feed, "id": "5333", "feedUrl": "nothing"}
rss = {
    f"ntfsrss_{GUILD_A}": {
        "id": GUILD_A,
        "feeds": [feed, new_feed, broken_feed],
        "premium": [{"start": 1500000000, "duration": 60}, {"start": -1, "duration": -1}],
    },
    f"ntfsrssd_{GUILD_A}_5111": {"fetchedURL": ["https://example.com/1", None]},
    # Not a Showtimes server
    "ntfsrss_200000000000000400": {"id": "200000000000000400", "feeds": [feed], "premium": True},
}
rss = {key: json.dumps(value) for key, value in rss.items()}
# Not .json, git ignores those in here
(HERE / "fansubrss.txt").write_text(json.dumps(rss, indent=1) + "\n")
