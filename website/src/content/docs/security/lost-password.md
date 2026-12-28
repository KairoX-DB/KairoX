---
title: Lost admin password
description: Find the admin password the installer saved, or reset it from the server without losing data.
---

You need a shell on the server with `sudo` rights. Your time series data is
not touched by anything on this page.

## 1. Look up the saved password

If you used the [one-step installer](../../install/one-step/), it saved the
password it generated. Show it with:

```sh
sudo kairoxctl info
```

```text
  Credentials  /etc/kairox/credentials.txt
    admin_user: admin
    admin_password: qTHh...
    api_key: kx_...
```

This is the password from the installation. If someone changed it in the web
UI later, the file still shows the old one: [reset it](#2-reset-the-password).

**In a cluster**, a server that joined uses the logins of the cluster, not
its own. Run the command on the first server, the one that started the
cluster, and use that password everywhere.

## 2. Reset the password

This removes the old admin password, so KairoX asks for a new one as on the
first start. Other users, groups, access rules and API keys are kept.

1. Remove the old password:

   ```sh
   sudo docker exec kairox-cassandra-1 cqlsh -e \
     "CONSISTENCY LOCAL_QUORUM; DELETE FROM kairos_security.kv WHERE k='admin'"
   ```

2. Wait about 30 seconds, then get the new setup token from the log. No
   restart is needed.

   ```sh
   sudo docker logs kairox-kairox-1 2>&1 | grep setup_token | tail -n 1
   ```

   ```text
   WARN ... no admin password is set: open the web UI ... setup_token=rzqwLz...
   ```

3. Open the web UI (`http://<server>:8080`) and refresh the page. Paste the
   token, the part after `setup_token=`, and choose a new password.

In a cluster, do this on one server only and open the web UI of that same
server: each server logs its own token. The new password then applies to every
server.

`kairoxctl info` keeps showing the old password after a reset, so store the
new one in your password manager.

### Other installs

The container names above are those of the one-step installer. For other
installs, run the same `DELETE` with `cqlsh` on a Cassandra node, and read the
token where KairoX logs:

| Install | Setup token |
|---|---|
| Docker | `docker logs kairox 2>&1 \| grep setup_token \| tail -n 1` |
| systemd | `journalctl -u kairox \| grep setup_token \| tail -n 1` |
| Kubernetes | `kubectl logs <pod> \| grep setup_token \| tail -n 1` |

If you changed `security_keyspace` in `kairox.toml`, use that name instead of
`kairos_security`.

## The account is locked

After 5 wrong passwords the account is locked for 15 minutes, and a reset does
not lift the lock. Wait, or see
[how to unlock it](../../security/overview/#sign-in-notice-and-account-lockout).

## Another user lost their password

No reset is needed: an administrator opens **Security > Users**, edits the
user and types a new password under *Reset password*.
