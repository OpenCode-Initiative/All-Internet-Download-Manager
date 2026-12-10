#!/bin/sh
# Removes the system registration made by postinst. On an upgrade the
# registration stays. The executable is already gone at this point, so the
# files are deleted directly, and only if they are really ours. Per-user
# registrations (~/.config) stay: before removing the package, each user can
# run `aidm-native-host uninstall`.
case "$1" in
  remove|purge)
    for dir in /etc/opt/chrome /etc/opt/edge /etc/chromium /usr/lib/mozilla; do
      file="$dir/native-messaging-hosts/com.aidm.host.json"
      if [ -f "$file" ] && grep -q '"com.aidm.host"' "$file"; then
        rm -f "$file"
      fi
    done
    ;;
esac
exit 0
