#!/bin/sh
# Deb prerm: removing or upgrading the package keeps user data. Only a purge
# deletes it, in postrm. To delete it now, run
# bash /usr/lib/nyx-agent/uninstall-userdata.sh before removing.
set -e

case "$1" in
  remove)
    echo "nyx-agent: your data stays. Run 'sudo apt purge nyx-agent' to delete it too."
    ;;
  upgrade|deconfigure|failed-upgrade)
    ;;
  *)
    ;;
esac

exit 0
