KairoX Historian for Linux
==========================

Install (Ubuntu, Debian, RHEL, Rocky, Fedora and other Docker-capable Linux):

    unzip kairox-*-linux-*.zip        (or: tar xzf kairox-*-linux-*.tar.gz)
    cd kairox-*-linux-*
    sudo ./install.sh

On a first install it asks for the data folder (put it on your largest
disk), the port, whether every data request needs a login and whether to
turn on Beast mode (long queries use every CPU core; default no). Press
Enter to keep a default. To install without questions, pass the settings as
options and add --yes, for example:

    sudo ./install.sh --data /data/kairox --port 8080 --yes

Then the installer:
  * installs Docker if this server does not have it,
  * loads the KairoX image from this folder and downloads Cassandra 5.0,
  * puts the program in /opt/kairox, settings in /etc/kairox and data in
    /var/lib/kairox,
  * starts KairoX and Cassandra and waits until both are healthy,
  * sets a generated admin password and creates an API key,
  * prints the web address, the admin password and the API key.

The admin password and API key are saved in /etc/kairox/credentials.txt
(readable by root only). See them again with:  kairoxctl info

Options:
  sudo ./install.sh --port 8081    use another port (default 8080)
  sudo ./install.sh --secure       every data request needs a login or API key
                                   (default: open)
  sudo ./install.sh --beast-mode   turn on Beast mode (default off; change it later
                                   in the web UI, Settings > Performance)
  sudo ./install.sh --data PATH    data folder (default /var/lib/kairox)
  sudo ./install.sh --yes          do not ask; use the options and defaults

Upgrade: unzip the new release and run its install.sh. Data, settings and
passwords are kept.

Manage:  kairoxctl status | logs | restart | stop | start | info
Remove:  kairoxctl uninstall           (keeps the data)
         kairoxctl uninstall --purge   (deletes everything)

Needs: 64-bit Linux (x86_64 or arm64, matching the zip), 2 GB memory or more
(4 GB+ for real use), 2 GB free disk, internet access during install for
Docker and Cassandra. Cassandra is not reachable from the network; only
the KairoX port is.

Documentation: https://kairox-db.github.io/KairoX/
