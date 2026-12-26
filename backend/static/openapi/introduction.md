Everything a program needs to work with Surcast: read what is on air, control stations, fill queues, manage the library and the program.

This API is stable. Fields and operations may be added, so ignore what you do not know. Nothing is removed or renamed within `v1`. Anything outside of `/api/v1` belongs to the panel and may change at any time.

# Authentication

Create an API token in the panel under **My account**. It starts with `sur_` and is shown once. Send it with every request:

```bash
curl https://radio.example.com/api/v1/stations \
  -H "Authorization: Bearer $SURCAST_TOKEN"
```

What is on air can be read without a token:

```bash
curl https://radio.example.com/api/v1/nowplaying
```

Audio players and links cannot send headers. Downloads that say so also take the token as `?token=`. Addresses end up in logs and browser histories, so use a token with few scopes there.

You can have as many tokens as you like. Give every program its own: it can be limited to scopes and stations, switched off and deleted without touching the others.

## Scopes

A request needs two things: the token's scope and the permission of the account behind it. Both are listed with every operation. A token never gets more than its account, and it loses rights together with the account.

A `write` scope includes `read` of the same area. A token without scopes in the panel ("everything my account may do") has all of them. A token limited to some stations sees no others.

{scopes}

# Requests and answers

Bodies are JSON unless an operation says otherwise. Times are RFC 3339 in UTC (`2026-03-01T18:30:00Z`). Times of day follow the clock of the server, and weekdays count from 0, which is Monday.

Where a station or playlist is expected in the path, its `id` works everywhere. Most operations also accept the `slug`.

```bash
# Skip the current song
curl -X POST https://radio.example.com/api/v1/stations/my-radio/stream/skip \
  -H "Authorization: Bearer $SURCAST_TOKEN"

# Upload a song and add it to the library of a station
curl https://radio.example.com/api/v1/songs \
  -H "Authorization: Bearer $SURCAST_TOKEN" \
  -F file=@song.mp3 \
  -F 'station_ids=["0b5c7d1e-9a34-4a52-8f0e-3f6d2f6f1c11"]'
```

## Pages

Long lists come in pages. Ask with `page`, which starts at 1, and `per_page`. The answer repeats both and contains `total`, the number of entries on all pages.

```bash
curl "https://radio.example.com/api/v1/songs/search?q=love&page=2&per_page=50" \
  -H "Authorization: Bearer $SURCAST_TOKEN"
```

## Errors

Every error has the same shape:

```json
{ "error": "Station not found", "code": "NOT_FOUND", "category": "not_found" }
```

Decide by `code`, which never changes its meaning. `error` is a hint for developers and may be reworded. The codes to expect are listed with each operation. Any operation can also fail with 500 `INTERNAL` or `DB_ERROR`; the reason is in the logs of the server.

A station the token must not see answers 404, like one that does not exist.

# Streams

The stream addresses are part of `/nowplaying`. Take them from there, because they depend on the settings of the server: they lead to Icecast or, with a public address set, to `/listen/<path of the mount>` on the address of the panel. Streams have no end and no ranges; the request header `Icy-MetaData: 1` asks for song titles inside of them.

# Rate limits

Each token may send {limit} requests per minute. Requests without a token share the same number per address. Every answer that counts tells how much is left:

| Header | Meaning |
| --- | --- |
| `X-RateLimit-Limit` | Requests per minute |
| `X-RateLimit-Remaining` | Requests left in this minute |
| `X-RateLimit-Reset` | Seconds until the count starts over |

After that the answer is 429 `RATE_LIMITED`, with `Retry-After` in seconds. Do not poll for changes: use `GET /sse/nowplaying`, the gateway or webhooks.

# Events

There are two ways to hear about events as they happen. Both send the same JSON, described under **Webhooks** at the end of this page.

- **Webhooks**: Surcast calls an address of yours. Create them in the settings of a station or with the operations under *Webhooks*. Check `X-Surcast-Signature`, the HMAC-SHA256 of the raw body with your secret, before you trust a request.
- **Gateway**: your program keeps a WebSocket open and also sends commands through it.
