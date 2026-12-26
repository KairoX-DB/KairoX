---
title: TLS and HTTPS
description: HTTPS with an automatic or your own certificate, and TLS to Cassandra.
---

KairoX uses **rustls** with the **aws-lc-rs** crypto provider and supports
TLS 1.2 and 1.3 on every connection: HTTP and Cassandra. Certificates
and keys are PEM files.

## HTTPS in one step: the automatic certificate

Turn on **Settings → HTTPS → Automatic certificate** and restart KairoX, or
set it in the config file:

```toml
[http]
self_signed_tls = true
# tls_names = ["historian.example.com", "203.0.113.10"]   # optional
```

With Docker, set `KAIROX_SELF_SIGNED_TLS=true` in the container's
environment instead.

KairoX then makes its own certificate and serves HTTPS on the same port:

- The certificate and its key are kept in `<data_dir>/tls/`
  (`self-signed.pem`, `self-signed.key`, readable by the kairox user only),
  so the same certificate is used after every restart.
- It lists `localhost`, the machine's host name, its IPv4 addresses and the
  specific addresses KairoX listens on. Add other names people use to reach
  the server, such as a DNS name or the Docker host's address, in
  **Extra names for the certificate** (`tls_names`). A new certificate is
  made when this list grows.
- It is valid for 825 days and renewed automatically 30 days before it
  expires; the HTTPS port switches to the new one without a restart.
- The log shows its SHA-256 fingerprint at start, and **Settings → HTTPS →
  Show certificate** shows it in the web UI.

Because no public authority signed it, browsers warn the first time.
Compare the fingerprint the browser shows (click the warning, then the
certificate details) with the one KairoX shows, then accept it. To avoid the
warning everywhere, import `self-signed.pem` as a trusted certificate on the
client machines, or use certificate files from your own or a public CA
(below). Files you give always take precedence over the automatic
certificate.

Clients that check certificates, such as scripts using `curl` or Python,
can trust this one file:

```sh
curl --cacert self-signed.pem https://historian.example.com:8080/api/v1/version
```

### Connectors

`[connectors] self_signed_tls = true` (Settings → Connectors → TLS with the
automatic certificate) encrypts the connector port with the same
certificate. Give connectors `self-signed.pem` as their CA certificate.
After an automatic renewal the connector port keeps the old certificate
until KairoX restarts; the old one stays valid for those last 30 days.

## HTTPS with your own certificate

```toml
[http]
listen = "0.0.0.0:8443"

[http.tls]
cert_file = "/etc/kairox/tls/server.pem"   # leaf first, then intermediates
key_file  = "/etc/kairox/tls/server.key"
```

- With TLS set, the port serves HTTPS only.
- Responses carry `Strict-Transport-Security` and the session cookie is
  marked `Secure`.
- After renewing certificates, reload without a restart:

```sh
sudo systemctl reload kairox    # sends SIGHUP
```

### Let's Encrypt with certbot

```sh
sudo certbot certonly --standalone -d historian.example.com
sudo install -d -o root -g kairox -m 750 /etc/kairox/tls
sudo cp /etc/letsencrypt/live/historian.example.com/fullchain.pem /etc/kairox/tls/server.pem
sudo cp /etc/letsencrypt/live/historian.example.com/privkey.pem  /etc/kairox/tls/server.key
sudo chgrp kairox /etc/kairox/tls/* && sudo chmod 640 /etc/kairox/tls/*
sudo systemctl reload kairox
```

Add the copy and reload steps to a certbot deploy hook to automate renewals.

## Cassandra

```toml
[storage.cassandra.tls]
ca_file   = "/etc/kairox/tls/cassandra-ca.pem"
# mutual TLS (optional)
cert_file = "/etc/kairox/tls/client.pem"
key_file  = "/etc/kairox/tls/client.key"
verify_hostname = true
```

- `ca_file` is the CA that signed the Cassandra node certificates.
- Set `verify_hostname = false` only when node certificates have no SAN for
  the address KairoX connects to (common with IP-only clusters). The chain is
  still verified.
- On the Cassandra side, enable `client_encryption_options` in
  `cassandra.yaml`; set `require_client_auth: true` for mutual TLS.

## A private CA for testing

```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
  -keyout ca.key -out ca.pem -days 365 -subj "/CN=KairoX test CA"
openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
  -keyout server.key -out server.csr -subj "/CN=historian.local"
openssl x509 -req -in server.csr -CA ca.pem -CAkey ca.key -CAcreateserial \
  -out server.pem -days 365 \
  -extfile <(printf "subjectAltName=DNS:historian.local,IP:127.0.0.1")
```

## Servers and clients

Servers in a cluster talk to each other over mutual TLS. Users can also sign
in with a client certificate: see [Authentication](../../api/auth/#client-certificates).
