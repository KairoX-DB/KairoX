---
title: KairoX REST API overview
description: Endpoints, conventions, errors and authentication for the KairoX HTTP API.
---

The HTTP API listens on port 8080 (`[http] listen`) and follows KairoX's
KairosDB 1.3 compatibility contract. Request and response bodies are JSON.
Request bodies may be gzip-compressed (`Content-Encoding: gzip`) and may be up
to 64 MiB.

## Endpoints

| Method | Path | Purpose | Needs |
|---|---|---|---|
| `POST` | `/api/v1/datapoints` | [Write data points](../../api/write/) | write |
| `POST` | `/api/v1/datapoints/query` | [Query data points](../../api/query/) | read |
| `POST` | `/api/v1/datapoints/query/tags` | [Tags of matching series](../../api/metadata/#query-tags) | read |
| `POST` | `/api/v1/datapoints/delete` | [Delete points in a range](../../api/metadata/#delete-data-points) | write |
| `DELETE` | `/api/v1/metric/{name}` | [Delete a metric](../../api/metadata/#delete-a-metric) | write |
| `GET` | `/api/v1/metricnames` | [List metric names](../../api/metadata/#metric-tag-names-and-values) (`?prefix=`) | read |
| `GET` | `/api/v1/tagnames` | List tag names | read |
| `GET` | `/api/v1/tagvalues` | List tag values | read |
| `GET` | `/api/v1/version` | Server version | none |
| `GET` | `/api/v1/health/check` | `204` when healthy, `503` when not | none |
| `GET` | `/api/v1/health/status` | Health details | none |
| `POST` | `/mcp` | [MCP server for AI assistants](../../connectors/ai-assistants/) | read |
| | `/api/v1/auth/*`, `/api/v1/apikeys` | [Auth and API keys](../../api/auth/) | see page |

"Needs" applies in `authenticated` mode. In `passwordless` mode (the default,
matching KairosDB) read and write need no credentials; admin endpoints always
do. See [Security model](../../security/overview/).

## Authentication

Send one of:

- `Authorization: Bearer kx_...` with an [API key](../../security/api-keys/)
- HTTP Basic with the admin password, or any user name with an API key as
  the password (useful for clients that only support Basic)
- The `kairox_session` cookie set by the web UI login

## Responses and errors

| Status | Meaning |
|---|---|
| `200` | Success with a JSON body |
| `204` | Success with no body (writes, deletes, health check) |
| `400` | Invalid JSON or request; the body lists the problems |
| `401` / `403` | Missing or insufficient credentials |
| `404` | Unknown `/api/...` path (JSON body) |
| `503` | The write-ahead log is full, the backend is unavailable, or KairoX has just started and has not read its users and keys yet. Retry with backoff. |

Errors use KairosDB's shape:

```json
{ "errors": ["metric[0](name=boiler.temp).tags count must be greater than or equal to 1."] }
```

## Security headers

Every response carries `X-Frame-Options: DENY`, `X-Content-Type-Options:
nosniff` and `Referrer-Policy: no-referrer`. Over HTTPS, responses also carry
`Strict-Transport-Security`.

## OpenAPI

The server describes its API in OpenAPI 3.1 at `GET /api/v1/openapi.json`
(no credentials needed). Load it into Swagger UI, Postman or a client
generator. The same file is in the repository as
[`docs/openapi.json`](https://github.com/KairoX-DB/KairoX/blob/main/docs/openapi.json),
and the web UI generates its TypeScript types from it.
